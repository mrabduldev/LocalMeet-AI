import AVFoundation
import CoreGraphics
import Foundation
import ScreenCaptureKit

if CommandLine.arguments.count == 2, CommandLine.arguments[1] == "--preview-camera" {
    CameraPreview().run()
}

if CommandLine.arguments.count == 3, CommandLine.arguments[1] == "--recover-live-segments" {
    let root = URL(fileURLWithPath: CommandLine.arguments[2], isDirectory: true)
    let result = try LiveSegmentWriter.recover(root)
    print("Recovered \(result.groups) complete live groups; quarantined \(result.quarantined).")
    exit(0)
}

struct DesktopCaptureOptions: Decodable {
    let systemAudio: Bool
    let camera: Bool
    let microphone: Bool
    var cameraDevice: String? = nil
    var microphoneDevice: String? = nil
    var isolateToneFixture: Bool? = nil
    var screen: Bool? = nil
}
if (3...4).contains(CommandLine.arguments.count), CommandLine.arguments[1] == "--record-desktop" {
    let run = URL(fileURLWithPath: CommandLine.arguments[2], isDirectory: true)
    let options = CommandLine.arguments.count == 4
        ? try JSONDecoder().decode(DesktopCaptureOptions.self, from: Data(CommandLine.arguments[3].utf8))
        : DesktopCaptureOptions(systemAudio: true, camera: true, microphone: true)
    let screen = options.screen ?? true
    var sources: [LiveSource] = screen ? [.screen] : []
    var devices: [AVMediaType] = []
    if options.systemAudio { sources.append(.systemAudio) }
    if options.camera { sources.append(.camera); devices.append(.video) }
    if options.microphone { sources.append(.microphone); devices.append(.audio) }
    guard screen || options.systemAudio || options.microphone else {
        FileHandle.standardOutput.write(Data("LOCALMEET fault Choose a microphone or system audio to record without the screen.\n".utf8))
        exit(9)
    }
    let writer: LiveSegmentWriter
    do {
        writer = try LiveSegmentWriter(root: run.appendingPathComponent("segments"), interrupt: false, sources: sources)
    } catch LiveSegmentError.lowDisk {
        FileHandle.standardOutput.write(Data("LOCALMEET fault Not enough free space to start recording. At least 512 MiB is reserved for safe finalization.\n".utf8))
        exit(9)
    } catch {
        FileHandle.standardOutput.write(Data("LOCALMEET fault Could not prepare recording storage.\n".utf8))
        exit(9)
    }
    if !screen {
        VoiceSession(segments: writer, mediaTypes: devices, systemAudio: options.systemAudio,
                     cameraDevice: options.cameraDevice, microphoneDevice: options.microphoneDevice).run()
    }
    ScreenFixture(outputURL: run.appendingPathComponent("reference.mp4"), mediaTypes: devices,
                  saveDevices: false, captureSeconds: 0, segments: writer, desktopSession: true,
                  systemAudio: options.systemAudio, cameraDevice: options.cameraDevice, microphoneDevice: options.microphoneDevice, isolateToneFixture: options.isolateToneFixture == true).run()
}

let deviceModes: [String: [AVMediaType]] = [
    "--record-fixture": [],
    "--record-with-camera": [.video],
    "--record-with-mic": [.audio],
    "--record-with-devices": [.video, .audio],
    "--record-with-files": [.video, .audio],
    "--record-with-optical": [.video, .audio],
    "--record-with-segments": [.video, .audio],
    "--record-with-sync-slow": [.video, .audio],
    "--record-with-segment-interruption": [.video, .audio],
    "--record-with-segment-soak": [.video, .audio]
]
if CommandLine.arguments.count == 3, let mediaTypes = deviceModes[CommandLine.arguments[1]] {
    let destination = URL(fileURLWithPath: CommandLine.arguments[2])
    let optical = CommandLine.arguments[1] == "--record-with-optical"
    let saveDevices = optical || CommandLine.arguments[1] == "--record-with-files"
    let trackPaths = saveDevices
        ? ["camera.mov", "microphone.m4a", "timing.json", "file-anchors.json"].map { destination.deletingLastPathComponent().appendingPathComponent($0) }
        : []
    guard ([destination] + trackPaths).allSatisfy({ !FileManager.default.fileExists(atPath: $0.path) }) else {
        FileHandle.standardError.write(Data("Fixture destination already exists.\n".utf8))
        exit(2)
    }
    let interrupted = CommandLine.arguments[1] == "--record-with-segment-interruption"
    let soak = CommandLine.arguments[1] == "--record-with-segment-soak"
    let slowSync = CommandLine.arguments[1] == "--record-with-sync-slow"
    let segmented = soak || interrupted || slowSync || CommandLine.arguments[1] == "--record-with-segments"
    let segments = segmented ? try LiveSegmentWriter(
        root: destination.deletingLastPathComponent().appendingPathComponent("segments"), interrupt: interrupted
    ) : nil
    let captureSeconds: Double = soak ? 45 : (slowSync ? 24 : ((optical || segmented) ? 12 : 5))
    ScreenFixture(outputURL: destination, mediaTypes: mediaTypes, saveDevices: saveDevices,
                  captureSeconds: captureSeconds, segments: segments).run()
}

guard let line = readLine(),
      let request = try JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
      request["version"] as? Int == 1,
      let id = request["id"] as? Int,
      let method = request["method"] as? String, ["preflight", "devices"].contains(method) else {
    FileHandle.standardError.write(Data("Invalid capture probe request\n".utf8))
    exit(2)
}

let configuration = SCStreamConfiguration()
configuration.capturesAudio = true
let camera = AVCaptureDevice.DiscoverySession(
    deviceTypes: [.builtInWideAngleCamera, .external], mediaType: .video, position: .unspecified
)
let microphone = AVCaptureDevice.DiscoverySession(
    deviceTypes: [.microphone, .external], mediaType: .audio, position: .unspecified
)
let result: [String: Any] = method == "devices" ? [
    "cameras": camera.devices.map { ["id": $0.uniqueID, "name": $0.localizedName] },
    // Bluetooth mics force headsets into call mode (narrowband audio for both directions); the UI warns about it.
    "microphones": microphone.devices.map { device -> [String: Any] in
        let transport = UInt32(bitPattern: device.transportType)
        return ["id": device.uniqueID, "name": device.localizedName,
                "bluetooth": transport == 0x626C_7565 || transport == 0x626C_6561,  // 'blue', 'blea'
                "isDefault": device.uniqueID == AVCaptureDevice.default(for: .audio)?.uniqueID]
    }
] : [
    "systemAudioAPI": configuration.capturesAudio,
    "screenPermission": CGPreflightScreenCaptureAccess(),
    "cameraPermission": AVCaptureDevice.authorizationStatus(for: .video).rawValue,
    "microphonePermission": AVCaptureDevice.authorizationStatus(for: .audio).rawValue,
    "cameraCount": camera.devices.count,
    "microphoneCount": microphone.devices.count
]
let response = try JSONSerialization.data(withJSONObject: ["version": 1, "id": id, "result": result])
FileHandle.standardOutput.write(response + Data([10]))
