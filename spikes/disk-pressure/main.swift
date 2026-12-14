import AVFoundation
import CoreMedia
import CoreVideo
import Foundation

func videoFrame(host: Double) throws -> CMSampleBuffer {
    var pixel: CVPixelBuffer?
    guard CVPixelBufferCreate(nil, 160, 96, kCVPixelFormatType_32BGRA, nil, &pixel) == kCVReturnSuccess,
          let pixel else { fatalError("pixel buffer") }
    var format: CMVideoFormatDescription?
    guard CMVideoFormatDescriptionCreateForImageBuffer(allocator: nil, imageBuffer: pixel, formatDescriptionOut: &format) == noErr,
          let format else { fatalError("video format") }
    var timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: 25),
                                    presentationTimeStamp: CMTime(seconds: host, preferredTimescale: 48_000),
                                    decodeTimeStamp: .invalid)
    var sample: CMSampleBuffer?
    guard CMSampleBufferCreateReadyWithImageBuffer(allocator: nil, imageBuffer: pixel, formatDescription: format,
                                                   sampleTiming: &timing, sampleBufferOut: &sample) == noErr,
          let sample else { fatalError("video sample") }
    return sample
}

let root = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
let reserve: UInt64 = 16 * 1024 * 1024
do {
    _ = try LiveSegmentWriter(root: root, interrupt: false)
    fatalError("Default reserve must reject the small isolated volume")
} catch LiveSegmentError.lowDisk {
    print("Preflight default 512 MiB reserve rejected disposable volume.")
}
let writer = try LiveSegmentWriter(root: root, interrupt: false, minimumFreeBytes: reserve)
let fault = DispatchSemaphore(value: 0)
writer.enableLiveHealthMonitor(timeout: 10) { fault.signal() }
let origin = 100.0
let clock = CMClockGetHostTimeClock()
let audio = try SyntheticAudio(startSeconds: origin)
writer.begin(at: origin)
for index in 0..<370 {
    let host = origin + Double(index) / 100
    let pcm = try audio.sampleBuffer(index: index)
    writer.submit(.systemAudio, pcm, clock: clock)
    writer.submit(.microphone, pcm, clock: clock)
    if index % 4 == 0 {
        let sample = try videoFrame(host: host)
        writer.submit(.screen, sample, clock: clock)
        writer.submit(.camera, sample, clock: clock)
    }
    Thread.sleep(forTimeInterval: 0.025)
}
for _ in 0..<30 {
    if FileManager.default.fileExists(atPath: root.appendingPathComponent("group-0/group.json").path) { break }
    Thread.sleep(forTimeInterval: 0.1)
}
guard FileManager.default.fileExists(atPath: root.appendingPathComponent("group-0/group.json").path) else {
    fatalError("first group must be committed before pressure")
}
let filler = root.deletingLastPathComponent().appendingPathComponent("filler.bin")
guard FileManager.default.createFile(atPath: filler.path, contents: nil) else { fatalError("filler") }
let handle = try FileHandle(forWritingTo: filler)
let block = Data(repeating: 0xa5, count: 1024 * 1024)
func free() throws -> UInt64 {
    let attributes = try FileManager.default.attributesOfFileSystem(forPath: root.path)
    return (attributes[.systemFreeSize] as! NSNumber).uint64Value
}
let before = try free()
while try free() >= reserve {
    try handle.write(contentsOf: block)
    try handle.synchronize()
}
try handle.close()
print("Isolated volume free bytes before pressure: \(before), after: \(try free())")
guard fault.wait(timeout: .now() + 5) == .success else { fatalError("disk guard not triggered") }
let done = DispatchSemaphore(value: 0)
writer.stop { result in
    guard case .failure(let failure) = result, case LiveSegmentError.lowDisk = failure else {
        fatalError("expected low disk error: \(result)")
    }
    done.signal()
}
guard done.wait(timeout: .now() + 10) == .success else { fatalError("stop timeout") }
guard FileManager.default.fileExists(atPath: root.appendingPathComponent("group-0/group.json").path) else { fatalError("lost committed group") }
print("Low-disk guard stopped writer; committed group preserved.")
