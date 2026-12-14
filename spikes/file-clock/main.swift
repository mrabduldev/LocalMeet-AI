import AVFoundation
import CoreMedia
import Foundation

enum CalibrationError: Error { case skippedBuffers }

let source = try SyntheticAudio(startSeconds: 17)
let output = URL(fileURLWithPath: CommandLine.arguments[1])
let first = try source.sampleBuffer(index: 0)
let track = try FixtureTrack(url: output, type: .audio, firstSample: first)
try track.append(first, hostPTS: source.sessionStart.seconds)
for index in 1..<120 {
    try track.append(source.sampleBuffer(index: index))
    Thread.sleep(forTimeInterval: 0.005)
}
guard track.dropped == 0 else { throw CalibrationError.skippedBuffers }
let done = DispatchSemaphore(value: 0)
track.finish { result in
    switch result {
    case .success(let details): print(details)
    case .failure(let error):
        FileHandle.standardError.write(Data("\(error)\n".utf8))
        exit(1)
    }
    done.signal()
}
guard done.wait(timeout: .now() + 10) == .success else { throw FixtureTrackError.cannotFinish }

let clockDone = DispatchSemaphore(value: 0)
Task.detached {
    do {
        let anchor = try await track.fileAnchor()
        print(String(decoding: try JSONEncoder().encode(anchor), as: UTF8.self))
        clockDone.signal()
    } catch {
        FileHandle.standardError.write(Data("\(error)\n".utf8))
        exit(1)
    }
}
guard clockDone.wait(timeout: .now() + 10) == .success else { throw FixtureTrackError.missingAnchor }
