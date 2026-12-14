import AVFoundation
import Foundation

enum ProbeError: Error {
    case usage
    case droppedBuffers
}

func write(_ store: SegmentStore, sequence: Int, previous: [Segment], interrupt: String) throws -> Segment {
    let source = try SyntheticAudio(startSeconds: Double(sequence))
    let first = try source.sampleBuffer(index: 0)
    let track = try FixtureTrack(url: store.stagingURL(sequence: sequence), type: .audio, firstSample: first)
    try track.append(first)
    for index in 1..<100 {
        try track.append(source.sampleBuffer(index: index))
        if index == 20 { killIf("mid-write", interrupt) }
        Thread.sleep(forTimeInterval: 0.005)
    }
    guard track.dropped == 0 else { throw ProbeError.droppedBuffers }
    let done = DispatchSemaphore(value: 0)
    track.finish { result in
        if case let .failure(error) = result {
            FileHandle.standardError.write(Data("\(error)\n".utf8))
            exit(1)
        }
        done.signal()
    }
    guard done.wait(timeout: .now() + 10) == .success else { throw FixtureTrackError.cannotFinish }
    return try store.commit(sequence: sequence, startMilliseconds: sequence * 1000,
                            durationMilliseconds: 1000, previous: previous, interrupt: interrupt)
}

do {
    let arguments = CommandLine.arguments
    guard arguments.count == 3 || arguments.count == 4 else { throw ProbeError.usage }
    let store = try SegmentStore(root: URL(fileURLWithPath: arguments[2], isDirectory: true))
    var segments = try store.recover()
    if arguments[1] == "append" {
        let interrupt = arguments.count == 4 ? arguments[3] : "none"
        let segment = try write(store, sequence: segments.count, previous: segments, interrupt: interrupt)
        segments.append(segment)
    } else if arguments[1] != "recover" {
        throw ProbeError.usage
    }
    print(String(decoding: try JSONEncoder().encode(segments), as: UTF8.self))
} catch {
    FileHandle.standardError.write(Data("\(error)\n".utf8))
    exit(1)
}
