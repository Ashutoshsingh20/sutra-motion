import AppKit
import AVFoundation
// plays a movie in a borderless window with Apple's player, which lines sound and picture up itself
let app = NSApplication.shared; app.setActivationPolicy(.accessory)
let h = NSScreen.main!.frame.height
let w = NSWindow(contentRect: NSRect(x: 120, y: h - 140 - 384, width: 640, height: 384), styleMask: .borderless, backing: .buffered, defer: false)
w.level = .floating
let v = NSView(frame: NSRect(x: 0, y: 0, width: 640, height: 384)); v.wantsLayer = true
let p = AVPlayer(url: URL(fileURLWithPath: CommandLine.arguments[1])); p.volume = 0.15
let l = AVPlayerLayer(player: p); l.frame = v.bounds; l.videoGravity = .resize; v.layer!.addSublayer(l)
w.contentView = v; w.orderFrontRegardless(); p.play()
Timer.scheduledTimer(withTimeInterval: Double(CommandLine.arguments[2])!, repeats: false) { _ in exit(0) }
app.run()
