import AVFoundation
import CoreMedia

struct SyntheticAudio {
    static let rate: Int32 = 48_000
    let framesPerBuffer = 480
    let sessionStart: CMTime
    let description: CMAudioFormatDescription

    init(startSeconds: Double) throws {
        sessionStart = CMTime(seconds: startSeconds, preferredTimescale: Self.rate)
        var stream = AudioStreamBasicDescription(
            mSampleRate: Double(Self.rate), mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 2, mFramesPerPacket: 1, mBytesPerFrame: 2,
            mChannelsPerFrame: 1, mBitsPerChannel: 16, mReserved: 0
        )
        var format: CMAudioFormatDescription?
        try Self.requireSuccess(CMAudioFormatDescriptionCreate(
            allocator: nil, asbd: &stream, layoutSize: 0, layout: nil,
            magicCookieSize: 0, magicCookie: nil, extensions: nil, formatDescriptionOut: &format
        ))
        guard let format else { throw AudioFixtureError.missingBuffer }
        description = format
    }

    private static func requireSuccess(_ status: OSStatus) throws {
        guard status == noErr else { throw AudioFixtureError.coreMedia(status) }
    }

    func sampleBuffer(index: Int) throws -> CMSampleBuffer {
        let samples: [Int16] = (0..<framesPerBuffer).map { frame in
            let time = Double(index * framesPerBuffer + frame) / Double(Self.rate)
            return time >= 0.5 && time < 0.75 ? Int16(12_000 * sin(2 * .pi * 880 * time)) : 0
        }
        let size = framesPerBuffer * MemoryLayout<Int16>.size
        var block: CMBlockBuffer?
        try Self.requireSuccess(CMBlockBufferCreateWithMemoryBlock(
            allocator: nil, memoryBlock: nil, blockLength: size, blockAllocator: nil,
            customBlockSource: nil, offsetToData: 0, dataLength: size, flags: 0, blockBufferOut: &block
        ))
        guard let block else { throw AudioFixtureError.missingBuffer }
        try samples.withUnsafeBytes { bytes in
            guard let address = bytes.baseAddress else { throw AudioFixtureError.missingBuffer }
            try Self.requireSuccess(CMBlockBufferReplaceDataBytes(
                with: address, blockBuffer: block, offsetIntoDestination: 0, dataLength: size
            ))
        }
        var buffer: CMSampleBuffer?
        let presentationTime = sessionStart + CMTime(value: Int64(index * framesPerBuffer), timescale: Self.rate)
        try Self.requireSuccess(CMAudioSampleBufferCreateReadyWithPacketDescriptions(
            allocator: nil, dataBuffer: block, formatDescription: description, sampleCount: framesPerBuffer,
            presentationTimeStamp: presentationTime, packetDescriptions: nil, sampleBufferOut: &buffer
        ))
        guard let buffer else { throw AudioFixtureError.missingBuffer }
        return buffer
    }
}

enum AudioFixtureError: Error {
    case coreMedia(OSStatus)
    case missingBuffer
}
