import AVFoundation
import CoreMedia
import CoreVideo
import Darwin
import Foundation

enum GroupError: Error {
    case invalidFrame
    case invalidGroup
    case writerBusy
}

struct GroupTrack: Codable {
    let file: String
    let sha256: String
}

struct TrackGroup: Codable {
    let sequence: Int
    let startMilliseconds: Int
    let durationMilliseconds: Int
    let tracks: [GroupTrack]
}

let names = ["camera.mov", "microphone.m4a"]
let fm = FileManager.default

func groupName(_ index: Int) -> String { String(format: "segment-%08d", index) }

func recover(_ directory: URL) throws -> [TrackGroup] {
    let children = try fm.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
    let groups = children.filter { $0.lastPathComponent.hasPrefix("segment-") && $0.pathExtension.isEmpty }
        .sorted { $0.lastPathComponent < $1.lastPathComponent }
    let verified = try groups.enumerated().map { index, group in
        guard group.lastPathComponent == groupName(index) else { throw GroupError.invalidGroup }
        let entry = try JSONDecoder().decode(TrackGroup.self, from: Data(contentsOf: group.appendingPathComponent("group.json")))
        guard entry.sequence == index, entry.startMilliseconds == index * 1000,
              entry.durationMilliseconds == 1000, entry.tracks.map({ $0.file }) == names else {
            throw GroupError.invalidGroup
        }
        for track in entry.tracks {
            guard try NativeFiles.digest(group.appendingPathComponent(track.file)) == track.sha256 else {
                throw GroupError.invalidGroup
            }
        }
        return entry
    }
    for child in children where child.lastPathComponent.hasPrefix("segment-") && child.pathExtension == "part" {
        try fm.moveItem(at: child, to: directory.appendingPathComponent("quarantine-\(UUID().uuidString)"))
        try NativeFiles.sync(directory)
    }
    return verified
}

func videoFrame(_ index: Int, sequence: Int) throws -> CMSampleBuffer {
    var pixel: CVPixelBuffer?
    guard CVPixelBufferCreate(nil, 160, 96, kCVPixelFormatType_32BGRA, nil, &pixel) == kCVReturnSuccess,
          let pixel else { throw GroupError.invalidFrame }
    CVPixelBufferLockBaseAddress(pixel, [])
    if let base = CVPixelBufferGetBaseAddress(pixel) {
        memset(base, Int32(32 + (index % 24) * 8), CVPixelBufferGetBytesPerRow(pixel) * 96)
    }
    CVPixelBufferUnlockBaseAddress(pixel, [])
    var format: CMVideoFormatDescription?
    guard CMVideoFormatDescriptionCreateForImageBuffer(allocator: nil, imageBuffer: pixel, formatDescriptionOut: &format) == 0,
          let format else { throw GroupError.invalidFrame }
    var timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: 30),
                                    presentationTimeStamp: CMTime(value: Int64(sequence * 30 + index), timescale: 30),
                                    decodeTimeStamp: .invalid)
    var sample: CMSampleBuffer?
    guard CMSampleBufferCreateReadyWithImageBuffer(allocator: nil, imageBuffer: pixel, formatDescription: format,
                                                   sampleTiming: &timing, sampleBufferOut: &sample) == 0,
          let sample else { throw GroupError.invalidFrame }
    return sample
}

func finish(_ track: FixtureTrack) throws {
    guard track.dropped == 0 else { throw GroupError.invalidGroup }
    let done = DispatchSemaphore(value: 0)
    track.finish { result in
        if case let .failure(error) = result {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
        done.signal()
    }
    guard done.wait(timeout: .now() + 10) == .success else { throw GroupError.invalidGroup }
}

func interrupt(_ requested: String, at point: String) {
    if requested == point { _ = kill(getpid(), SIGKILL) }
}

func append(to directory: URL, sequence: Int, stop: String) throws {
    let name = groupName(sequence)
    let staging = directory.appendingPathComponent(name + ".part", isDirectory: true)
    try fm.createDirectory(at: staging, withIntermediateDirectories: false)
    try NativeFiles.sync(directory)
    let source = try SyntheticAudio(startSeconds: Double(sequence))
    let microphone = try FixtureTrack(url: staging.appendingPathComponent(names[1]), type: .audio, firstSample: source.sampleBuffer(index: 0))
    let camera = try FixtureTrack(url: staging.appendingPathComponent(names[0]), type: .video, firstSample: videoFrame(0, sequence: sequence))
    for index in 0..<100 {
        try microphone.append(source.sampleBuffer(index: index))
        let frame = index * 30 / 100
        if index == 0 || (index - 1) * 30 / 100 != frame {
            try camera.append(videoFrame(frame, sequence: sequence))
        }
        Thread.sleep(forTimeInterval: 0.006)
    }
    try finish(microphone)
    interrupt(stop, at: "between-tracks")
    try finish(camera)
    let tracks = try names.map { file in
        let url = staging.appendingPathComponent(file)
        try NativeFiles.sync(url)
        return GroupTrack(file: file, sha256: try NativeFiles.digest(url))
    }
    let manifest = staging.appendingPathComponent("group.json")
    let entry = TrackGroup(sequence: sequence, startMilliseconds: sequence * 1000,
                           durationMilliseconds: 1000, tracks: tracks)
    try JSONEncoder().encode(entry).write(to: manifest, options: .withoutOverwriting)
    try NativeFiles.sync(manifest)
    try NativeFiles.sync(staging)
    interrupt(stop, at: "before-publish")
    let final = directory.appendingPathComponent(name)
    guard renamex_np(staging.path, final.path, UInt32(RENAME_EXCL)) == 0 else {
        throw GroupError.invalidGroup
    }
    try NativeFiles.sync(directory)
    interrupt(stop, at: "after-publish")
}

func run() throws {
    let args = CommandLine.arguments
    guard args.count == 3 || args.count == 4 else { throw GroupError.invalidGroup }
    let directory = URL(fileURLWithPath: args[2], isDirectory: true)
    let lock = open(directory.appendingPathComponent(".group-lock").path, O_CREAT | O_RDWR, 0o600)
    guard lock >= 0 else { throw GroupError.writerBusy }
    defer { close(lock) }
    guard flock(lock, LOCK_EX | LOCK_NB) == 0 else { throw GroupError.writerBusy }
    let existing = try recover(directory)
    if args[1] == "append" {
        try append(to: directory, sequence: existing.count, stop: args.count == 4 ? args[3] : "")
    } else if args[1] == "append-series", args.count == 4, let count = Int(args[3]), (1...30).contains(count) {
        for sequence in existing.count..<(existing.count + count) {
            try append(to: directory, sequence: sequence, stop: "")
        }
    } else if args[1] != "recover" {
        throw GroupError.invalidGroup
    }
    print(String(decoding: try JSONEncoder().encode(recover(directory)), as: UTF8.self))
}

do {
    try run()
} catch {
    FileHandle.standardError.write(Data("\(error)\n".utf8))
    exit(1)
}
