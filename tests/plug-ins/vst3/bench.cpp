// Sutra Motion Test Bench: a VST3 effect that misbehaves on request, for the tests of the VST3 host.
//
// Component and controller are one object here; the plug-ins of the SDK that the tests also use keep
// them apart. Built by ../build.sh against the MIT-licensed VST3 SDK, never shipped with the app.

#include "public.sdk/source/main/pluginfactory.h"
#include "public.sdk/source/vst/vstsinglecomponenteffect.h"
#include "base/source/fstreamer.h"
#include "pluginterfaces/base/ustring.h"
#include "pluginterfaces/vst/ivstparameterchanges.h"

#include <algorithm>
#include <cmath>
#include <csignal>
#include <cstdio>
#include <cstring>
#include <limits>
#include <unistd.h>
#include <vector>

using namespace Steinberg;
using namespace Steinberg::Vst;

namespace {

enum : ParamID { kGain = 7, kAction = 11, kDelay = 13, kLevel = 17, kMeter = 19, kFixed = 23, kEcho = 29 };
enum Action { kPass, kCrash, kHang, kNaN, kSlow, kFail };
constexpr int32 kLongest = 4096;
constexpr int32 kFarthest = 48000;

class Bench : public SingleComponentEffect
{
public:
	static FUnknown* create (void*) { return static_cast<IAudioProcessor*> (new Bench); }

	tresult PLUGIN_API initialize (FUnknown* context) override
	{
		tresult r = SingleComponentEffect::initialize (context);
		if (r != kResultOk)
			return r;
		addAudioInput (STR16 ("In"), SpeakerArr::kStereo);
		addAudioInput (STR16 ("Side Chain"), SpeakerArr::kStereo, kAux, 0);
		addAudioOutput (STR16 ("Out"), SpeakerArr::kStereo);
		addUnit (new Unit (STR16 ("Trouble"), 1));
		// a range the controller converts itself, in decibels
		parameters.addParameter (new RangeParameter (STR16 ("Gain"), kGain, STR16 ("dB"), -60, 12, 0));
		auto* action = new StringListParameter (STR16 ("Action"), kAction, nullptr, ParameterInfo::kCanAutomate | ParameterInfo::kIsList, 1);
		for (auto* s : {STR16 ("Pass"), STR16 ("Crash"), STR16 ("Hang"), STR16 ("Not a Number"), STR16 ("Slow"), STR16 ("Fail")})
			action->appendString (s);
		parameters.addParameter (action);
		parameters.addParameter (new RangeParameter (STR16 ("Delay"), kDelay, STR16 ("smp"), 0, kLongest, 0, kLongest));
		// a value that is only readable as text: the plain value is the normalized one, as in most plug-ins
		parameters.addParameter (new Level);
		// a second copy this many samples later; unlike the samples of the SDK it says how long it rings
		parameters.addParameter (new RangeParameter (STR16 ("Echo"), kEcho, STR16 ("smp"), 0, kFarthest, 0, kFarthest));
		parameters.addParameter (STR16 ("Meter"), nullptr, 0, 0, ParameterInfo::kIsReadOnly, kMeter);
		parameters.addParameter (STR16 ("Fixed"), nullptr, 1, 0, 0, kFixed);
		return kResultOk;
	}

	tresult PLUGIN_API setBusArrangements (SpeakerArrangement* in, int32 ins, SpeakerArrangement* out, int32 outs) override
	{
		// stereo only, so a mono clip has to be adapted by the host
		if (ins < 1 || outs != 1 || in[0] != SpeakerArr::kStereo || out[0] != SpeakerArr::kStereo)
			return kResultFalse;
		return kResultTrue;
	}

	uint32 PLUGIN_API getLatencySamples () override { return static_cast<uint32> (delay); }
	uint32 PLUGIN_API getTailSamples () override { return static_cast<uint32> (delay + echo); }

	tresult PLUGIN_API setActive (TBool on) override
	{
		if (on)
			for (auto& l : line)
				l.assign (static_cast<size_t> (std::max (delay, int32 {1})), 0.f);
		for (auto& r : ring)
			r.assign (kFarthest + 1, 0.f);
		at = now = 0;
		return SingleComponentEffect::setActive (on);
	}

	tresult PLUGIN_API process (ProcessData& data) override
	{
		if (data.inputParameterChanges)
			for (int32 i = 0; i < data.inputParameterChanges->getParameterCount (); i++)
			{
				auto* q = data.inputParameterChanges->getParameterData (i);
				int32 offset = 0;
				ParamValue v = 0;
				if (!q || q->getPointCount () < 1 || q->getPoint (q->getPointCount () - 1, offset, v) != kResultOk)
					continue;
				apply (q->getParameterId (), v);
			}
		if (data.numSamples == 0 || data.numInputs == 0)
			return kResultOk;
		switch (action)
		{
			// SIGKILL is a death like any other to the host, and leaves no crash report on the Mac
			case kCrash: raise (SIGKILL); break;
			case kHang: for (;;) usleep (1000); break;
			case kSlow: usleep (static_cast<useconds_t> (3e6 * data.numSamples / processSetup.sampleRate)); break;
			case kFail: return kInternalError;
			default: break;
		}
		const float gain = static_cast<float> (std::pow (10., gainDb / 20.) * level);
		for (int32 n = 0; n < data.numSamples; n++)
		{
			for (int32 c = 0; c < data.outputs[0].numChannels; c++)
			{
				float x = data.inputs[0].channelBuffers32[c][n];
				if (delay > 0)
					std::swap (x, line[c & 1][at]);
				if (echo > 0)
				{
					auto& r = ring[c & 1];
					r[now] = x;
					x += r[(now + r.size () - static_cast<size_t> (echo)) % r.size ()];
				}
				data.outputs[0].channelBuffers32[c][n] = action == kNaN ? std::numeric_limits<float>::quiet_NaN () : x * gain;
			}
			now = (now + 1) % ring[0].size ();
			if (delay > 0)
				at = (at + 1) % static_cast<size_t> (delay);
		}
		return kResultOk;
	}

	tresult PLUGIN_API setState (IBStream* s) override
	{
		IBStreamer io (s, kLittleEndian);
		char tag[5] {};
		double g = 0, l = 1;
		int32 a = 0, d = 0, f = 0, e = 0;
		if (io.readRaw (tag, 4) != 4 || std::strcmp (tag, "SMTB") != 0 || !io.readDouble (g) || !io.readInt32 (a) || !io.readInt32 (d) || !io.readDouble (l) || !io.readInt32 (f) || !io.readInt32 (e))
			return kResultFalse;
		gainDb = g, action = a, delay = std::clamp (d, int32 {0}, kLongest), level = l, fixed = f, echo = std::clamp (e, int32 {0}, kFarthest);
		setParamNormalized (kGain, plainParamToNormalized (kGain, g));
		setParamNormalized (kAction, plainParamToNormalized (kAction, a));
		setParamNormalized (kDelay, plainParamToNormalized (kDelay, d));
		setParamNormalized (kLevel, l);
		setParamNormalized (kFixed, f);
		setParamNormalized (kEcho, plainParamToNormalized (kEcho, echo));
		return kResultOk;
	}

	tresult PLUGIN_API getState (IBStream* s) override
	{
		IBStreamer io (s, kLittleEndian);
		io.writeRaw ("SMTB", 4);
		io.writeDouble (gainDb), io.writeInt32 (action), io.writeInt32 (delay), io.writeDouble (level), io.writeInt32 (fixed), io.writeInt32 (echo);
		return kResultOk;
	}

private:
	/** Shown as decibels, stored as a factor from 0 to 1. */
	struct Level : Parameter
	{
		Level () : Parameter (STR16 ("Level"), kLevel, STR16 ("dB"), 1.0) {}
		void toString (ParamValue v, String128 out) const override
		{
			char text[32];
			if (v <= 0)
				std::snprintf (text, sizeof text, "-oo");
			else
				std::snprintf (text, sizeof text, "%.2f", 20 * std::log10 (v));
			UString (out, 128).fromAscii (text);
		}
	};

	void apply (ParamID id, ParamValue v)
	{
		switch (id)
		{
			case kGain: gainDb = -60 + 72 * v; break;
			case kAction: action = std::min<int32> (5, static_cast<int32> (v * 6)); break;
			case kDelay: {
				int32 d = std::min<int32> (kLongest, static_cast<int32> (v * (kLongest + 1)));
				if (d != delay)
				{
					delay = d;
					for (auto& l : line)
						l.assign (static_cast<size_t> (std::max (delay, int32 {1})), 0.f);
					at = 0;
					if (componentHandler)
						componentHandler->restartComponent (kLatencyChanged);
				}
				break;
			}
			case kLevel: level = v; break;
			case kEcho: echo = std::min<int32> (kFarthest, static_cast<int32> (v * (kFarthest + 1))); break;
			case kFixed: fixed = v >= 0.5; break;
			default: break;
		}
	}

	double gainDb = 0, level = 1;
	int32 action = kPass, delay = 0, fixed = 0, echo = 0;
	std::vector<float> line[2], ring[2];
	size_t at = 0, now = 0;
};

} // namespace

BEGIN_FACTORY_DEF ("Sutra Motion Tests", "", "")
DEF_CLASS2 (INLINE_UID (0x53757472, 0x614D6F74, 0x696F6E54, 0x62656E63), PClassInfo::kManyInstances, kVstAudioEffectClass, "Test Bench", 0,
            Vst::PlugType::kFx, "1.2.3", kVstVersionString, Bench::create)
END_FACTORY

bool InitModule () { return true; }
bool DeinitModule () { return true; }
