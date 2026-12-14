import AppKit
import AVFoundation
import QuartzCore

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let longMode = CommandLine.arguments.contains("--endurance")
// Endurance requires a continuously visible animated synthetic source even when the operator uses other apps.
let enduranceActivity = longMode ? ProcessInfo.processInfo.beginActivity(options: [.userInitiated, .latencyCritical], reason: "LocalMeet isolated endurance source") : nil
let opticalMode = CommandLine.arguments.contains("--reflected-light")
let fixtureFrame = opticalMode
    ? (NSScreen.main?.visibleFrame.insetBy(dx: 12, dy: 28) ?? NSRect(x: 0, y: 0, width: 900, height: 550))
    : NSRect(x: 0, y: 0, width: 520, height: 240)
let window = NSWindow(contentRect: fixtureFrame,
                      styleMask: [.titled, .closable], backing: .buffered, defer: false)
window.title = "LocalMeet Tone Fixture"
if longMode {
    window.level = .floating
    window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
}
let label = NSTextField(labelWithString: "LocalMeet capture test")
label.font = .systemFont(ofSize: 32, weight: .semibold)
label.frame = NSRect(x: 40, y: 115, width: 450, height: 50)
window.contentView?.addSubview(label)
let counter = NSTextField(labelWithString: "440 Hz reference tone")
counter.frame = NSRect(x: 40, y: 70, width: 450, height: 28)
window.contentView?.addSubview(counter)
let animationBar = NSView(frame: NSRect(x: 20, y: 25, width: 28, height: 20))
if longMode || opticalMode {
    animationBar.wantsLayer = true
    animationBar.layer?.backgroundColor = NSColor.systemTeal.cgColor
    window.contentView?.addSubview(animationBar)
}
window.center()
window.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)
let slowSync = CommandLine.arguments.contains("--slow-sync")
guard let toneURL = Bundle.main.url(forResource: slowSync ? "sync-tone" : "tone", withExtension: "wav") else {
    FileHandle.standardError.write(Data("The reference tone resource is missing.\n".utf8))
    exit(2)
}
let player = try AVAudioPlayer(contentsOf: toneURL)
player.numberOfLoops = -1
player.prepareToPlay()
if longMode { player.volume = 0.05 }
player.play()
let syncMode = opticalMode || CommandLine.arguments.contains("--sync-markers")
let baseline = opticalMode ? NSColor.black : NSColor.darkGray
let seam = NSView(frame: window.contentView?.bounds ?? .zero)
seam.autoresizingMask = [.width, .height]
seam.wantsLayer = true
seam.layer?.backgroundColor = baseline.cgColor
if syncMode { window.contentView?.addSubview(seam, positioned: .below, relativeTo: label) }

let marker = try Bundle.main.url(forResource: "marker", withExtension: "wav").map { try AVAudioPlayer(contentsOf: $0) }
if syncMode { marker?.prepareToPlay() }
let start = ProcessInfo.processInfo.systemUptime
let fixtureSeconds: Double = longMode ? 7600 : (CommandLine.arguments.contains("--soak") ? 105 : 70)
let markerPeriod = slowSync ? 2.0 : 1.0
var lastMarker = 0
var isLit = false
if syncMode {
    Timer.scheduledTimer(withTimeInterval: slowSync ? 1.0/120.0 : 0.025, repeats: true) { _ in
        let elapsed = slowSync ? player.currentTime : ProcessInfo.processInfo.systemUptime - start
        let index = Int(elapsed / markerPeriod)
        if index > lastMarker {
            lastMarker = index
            isLit = true
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            seam.layer?.backgroundColor = NSColor.white.cgColor
            CATransaction.commit()
            if !slowSync {
                marker?.currentTime = 0
                marker?.play()
            }
        } else if isLit && elapsed - Double(index) * markerPeriod > 0.25 {
            isLit = false
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            seam.layer?.backgroundColor = baseline.cgColor
            CATransaction.commit()
        }
    }
}
Timer.scheduledTimer(withTimeInterval: opticalMode ? (1.0/60.0) : (longMode ? (1.0/30.0) : 0.1), repeats: true) { _ in
    let elapsed = ProcessInfo.processInfo.systemUptime - start
    counter.stringValue = String(format: "440 Hz reference tone · %.3f s", elapsed)
    if longMode || opticalMode { animationBar.frame.origin.x = 20 + (elapsed.truncatingRemainder(dividingBy: 2) / 2) * 440 }
    if elapsed > fixtureSeconds { app.terminate(nil) }
}
app.run()
if let enduranceActivity { ProcessInfo.processInfo.endActivity(enduranceActivity) }
