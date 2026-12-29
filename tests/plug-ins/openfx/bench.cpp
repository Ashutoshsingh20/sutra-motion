// Sutra Motion Test Bench: an OpenFX filter that does simple things exactly and misbehaves on
// request, for the tests of the OpenFX host. It uses the plain C interface; the samples of the
// OpenFX project that the tests also use go through its C++ support library.
//
// Built by ../build.sh against the BSD-licensed OpenFX headers, never shipped with the app.

#include "ofxCore.h"
#include "ofxImageEffect.h"
#include "ofxParam.h"
#include "ofxProperty.h"

#include <cmath>
#include <csignal>
#include <cstring>
#include <initializer_list>
#include <limits>
#include <unistd.h>

#define EXPORT extern "C" __attribute__ ((visibility ("default")))

namespace {

OfxHost* host;
const OfxPropertySuiteV1* props;
const OfxImageEffectSuiteV1* effects;
const OfxParameterSuiteV1* params;

enum Action { kPass, kCrash, kHang, kFail, kNaN, kPrevious };

OfxPropertySetHandle define (OfxParamSetHandle set, const char* type, const char* name, const char* label, const char* parent = "")
{
	OfxPropertySetHandle p = nullptr;
	params->paramDefine (set, type, name, &p);
	props->propSetString (p, kOfxPropLabel, 0, label);
	props->propSetString (p, kOfxParamPropParent, 0, parent);
	return p;
}

OfxStatus describe (OfxImageEffectHandle e)
{
	OfxPropertySetHandle p;
	effects->getPropertySet (e, &p);
	props->propSetString (p, kOfxPropLabel, 0, "Test Bench");
	props->propSetString (p, kOfxImageEffectPluginPropGrouping, 0, "Sutra Motion/Tests");
	props->propSetString (p, kOfxImageEffectPropSupportedContexts, 0, kOfxImageEffectContextFilter);
	props->propSetString (p, kOfxImageEffectPropSupportedPixelDepths, 0, kOfxBitDepthFloat);
	props->propSetInt (p, kOfxImageEffectPropTemporalClipAccess, 0, 1);
	return kOfxStatOK;
}

OfxStatus describeInContext (OfxImageEffectHandle e)
{
	OfxPropertySetHandle p;
	for (auto* name : {"Source", "Output"})
	{
		effects->clipDefine (e, name, &p);
		props->propSetString (p, kOfxImageEffectPropSupportedComponents, 0, kOfxImageComponentRGBA);
		props->propSetInt (p, kOfxImageEffectPropTemporalClipAccess, 0, 1);
	}
	OfxParamSetHandle set;
	effects->getParamSet (e, &set);
	p = define (set, kOfxParamTypeDouble, "gain", "Gain");
	props->propSetDouble (p, kOfxParamPropDefault, 0, 1);
	props->propSetDouble (p, kOfxParamPropMin, 0, 0);
	props->propSetDouble (p, kOfxParamPropMax, 0, 4);
	props->propSetDouble (p, kOfxParamPropDisplayMin, 0, 0);
	props->propSetDouble (p, kOfxParamPropDisplayMax, 0, 2);
	p = define (set, kOfxParamTypeRGB, "tint", "Tint");
	for (int i = 0; i < 3; i++)
		props->propSetDouble (p, kOfxParamPropDefault, i, 1);
	p = define (set, kOfxParamTypeDouble2D, "spot", "Spot");
	props->propSetString (p, kOfxParamPropDoubleType, 0, kOfxParamDoubleTypeXYAbsolute);
	props->propSetString (p, kOfxParamPropDefaultCoordinateSystem, 0, kOfxParamCoordinatesNormalised);
	props->propSetDouble (p, kOfxParamPropDefault, 0, 0.5);
	props->propSetDouble (p, kOfxParamPropDefault, 1, 0.5);
	p = define (set, kOfxParamTypeInteger, "size", "Spot Size");
	props->propSetInt (p, kOfxParamPropMin, 0, 0);
	props->propSetInt (p, kOfxParamPropMax, 0, 500);
	define (set, kOfxParamTypeBoolean, "ahead", "Look Ahead");
	p = define (set, kOfxParamTypeString, "note", "Note");
	props->propSetString (p, kOfxParamPropDefault, 0, "as it was");
	define (set, kOfxParamTypeGroup, "trouble", "Trouble");
	p = define (set, kOfxParamTypeChoice, "action", "Action", "trouble");
	int n = 0;
	for (auto* s : {"Pass", "Crash", "Hang", "Fail", "Not a Number", "Previous Frame"})
		props->propSetString (p, kOfxParamPropChoiceOption, n++, s);
	define (set, kOfxParamTypePushButton, "press", "Press Me");
	return kOfxStatOK;
}

OfxParamHandle param (OfxImageEffectHandle e, const char* name)
{
	OfxParamSetHandle set;
	OfxParamHandle h = nullptr;
	effects->getParamSet (e, &set);
	params->paramGetHandle (set, name, &h, nullptr);
	return h;
}

int action (OfxImageEffectHandle e)
{
	int a = 0;
	params->paramGetValue (param (e, "action"), &a);
	return a;
}

struct Picture
{
	OfxPropertySetHandle handle = nullptr;
	char* data = nullptr;
	int bounds[4] {}, stride = 0;

	bool open (OfxImageEffectHandle e, const char* name, double time)
	{
		OfxImageClipHandle clip;
		if (effects->clipGetHandle (e, name, &clip, nullptr) != kOfxStatOK || effects->clipGetImage (clip, time, nullptr, &handle) != kOfxStatOK)
			return false;
		void* p = nullptr;
		props->propGetPointer (handle, kOfxImagePropData, 0, &p);
		props->propGetIntN (handle, kOfxImagePropBounds, 4, bounds);
		props->propGetInt (handle, kOfxImagePropRowBytes, 0, &stride);
		data = static_cast<char*> (p);
		return data;
	}
	~Picture ()
	{
		if (handle)
			effects->clipReleaseImage (handle);
	}
	float* at (int x, int y) const { return reinterpret_cast<float*> (data + static_cast<long> (y - bounds[1]) * stride) + 4 * (x - bounds[0]); }
};

OfxStatus render (OfxImageEffectHandle e, OfxPropertySetHandle in)
{
	double time = 0, scale[2] {1, 1};
	int w[4];
	props->propGetDouble (in, kOfxPropTime, 0, &time);
	props->propGetIntN (in, kOfxImageEffectPropRenderWindow, 4, w);
	props->propGetDoubleN (in, kOfxImageEffectPropRenderScale, 2, scale);
	const int a = action (e);
	switch (a)
	{
		// SIGKILL is a death like any other to the host, and leaves no crash report on the Mac
		case kCrash: raise (SIGKILL); break;
		case kHang: for (;;) usleep (1000); break;
		case kFail: return kOfxStatFailed;
		default: break;
	}
	Picture from, to;
	if (!from.open (e, "Source", a == kPrevious ? time - 1 : time) || !to.open (e, "Output", time))
		return kOfxStatFailed;
	double gain = 1, tint[3], x, y;
	int ahead = 0, size = 0;
	params->paramGetValueAtTime (param (e, "ahead"), time, &ahead);
	params->paramGetValueAtTime (param (e, "gain"), time + (ahead ? 1 : 0), &gain);
	params->paramGetValueAtTime (param (e, "tint"), time, tint, tint + 1, tint + 2);
	params->paramGetValueAtTime (param (e, "spot"), time, &x, &y);
	params->paramGetValueAtTime (param (e, "size"), time, &size);
	for (int j = w[1]; j < w[3]; j++)
		for (int i = w[0]; i < w[2]; i++)
		{
			const float* p = from.at (i, j);
			float* q = to.at (i, j);
			// canonical coordinates count full-resolution pixels from the bottom left corner
			const bool in = std::fabs ((i + 0.5) / scale[0] - x) < size && std::fabs ((j + 0.5) / scale[1] - y) < size;
			for (int c = 0; c < 3; c++)
				q[c] = in ? 1.f : a == kNaN ? std::numeric_limits<float>::quiet_NaN () : static_cast<float> (p[c] * gain * tint[c]);
			q[3] = in ? 1.f : p[3];
		}
	return kOfxStatOK;
}

OfxStatus entry (const char* what, const void* handle, OfxPropertySetHandle in, OfxPropertySetHandle out)
{
	auto e = static_cast<OfxImageEffectHandle> (const_cast<void*> (handle));
	if (!std::strcmp (what, kOfxActionLoad))
	{
		props = static_cast<const OfxPropertySuiteV1*> (host->fetchSuite (host->host, kOfxPropertySuite, 1));
		effects = static_cast<const OfxImageEffectSuiteV1*> (host->fetchSuite (host->host, kOfxImageEffectSuite, 1));
		params = static_cast<const OfxParameterSuiteV1*> (host->fetchSuite (host->host, kOfxParameterSuite, 1));
		return props && effects && params ? kOfxStatOK : kOfxStatErrMissingHostFeature;
	}
	if (!std::strcmp (what, kOfxActionDescribe))
		return describe (e);
	if (!std::strcmp (what, kOfxImageEffectActionDescribeInContext))
		return describeInContext (e);
	if (!std::strcmp (what, kOfxImageEffectActionGetFramesNeeded))
	{
		double t;
		props->propGetDouble (in, kOfxPropTime, 0, &t);
		const double range[2] {action (e) == kPrevious ? t - 1 : t, t};
		return props->propSetDoubleN (out, "OfxImageClipPropFrameRange_Source", 2, range);
	}
	if (!std::strcmp (what, kOfxImageEffectActionRender))
		return render (e, in);
	return kOfxStatReplyDefault;
}

void setHost (OfxHost* h) { host = h; }

OfxPlugin plugin {kOfxImageEffectPluginApi, 1, "in.sutrify.test.Bench", 1, 2, setHost, entry};

} // namespace

EXPORT int OfxGetNumberOfPlugins () { return 1; }
EXPORT OfxPlugin* OfxGetPlugin (int n) { return n == 0 ? &plugin : nullptr; }
