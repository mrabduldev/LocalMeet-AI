import Darwin
import Foundation

struct Segment: Codable, Equatable {
    let sequence: Int
    let startMilliseconds: Int
    let durationMilliseconds: Int
    let sha256: String

    var filename: String { "audio-\(sequence).m4a" }
}

enum SegmentStoreError: Error {
    case io(Int32, String)
    case integrity(String)
    case outOfOrder
}

final class SegmentStore {
    private let root: URL
    private let lockDescriptor: Int32
    private let fm = FileManager.default
    private let encoder = JSONEncoder()
    private let decoder = JSONDecoder()

    init(root: URL) throws {
        self.root = root
        let descriptor = open(root.appendingPathComponent(".writer-lock").path, O_CREAT | O_RDWR, 0o600)
        guard descriptor >= 0 else { throw SegmentStoreError.io(errno, "open writer lock") }
        guard flock(descriptor, LOCK_EX | LOCK_NB) == 0 else {
            let code = errno
            close(descriptor)
            throw SegmentStoreError.io(code, "take writer lock")
        }
        lockDescriptor = descriptor
        encoder.outputFormatting = [.sortedKeys, .prettyPrinted]
    }

    deinit { close(lockDescriptor) }

    private var manifest: URL { root.appendingPathComponent("manifest.json") }

    func stagingURL(sequence: Int) -> URL { root.appendingPathComponent("audio-\(sequence).part.m4a") }
    private func pendingURL(sequence: Int) -> URL { root.appendingPathComponent("audio-\(sequence).pending.json") }
    private func exists(_ path: URL) -> Bool { fm.fileExists(atPath: path.path) }

    private func persist<T: Encodable>(_ value: T, to url: URL) throws {
        let temporary = root.appendingPathComponent(".\(UUID().uuidString).tmp")
        try encoder.encode(value).write(to: temporary, options: .withoutOverwriting)
        try NativeFiles.sync(temporary)
        guard rename(temporary.path, url.path) == 0 else { throw SegmentStoreError.io(errno, "publish metadata") }
        try NativeFiles.sync(root)
    }

    private func validate(_ segment: Segment) throws {
        let file = root.appendingPathComponent(segment.filename)
        guard exists(file), try NativeFiles.digest(file) == segment.sha256 else {
            throw SegmentStoreError.integrity(segment.filename)
        }
    }

    private func quarantine(_ staging: URL) throws {
        let destination = root.appendingPathComponent("quarantine-\(UUID().uuidString).m4a")
        try fm.moveItem(at: staging, to: destination)
        try NativeFiles.sync(root)
    }

    func recover() throws -> [Segment] {
        var committed = exists(manifest) ? try decoder.decode([Segment].self, from: Data(contentsOf: manifest)) : []
        for (index, segment) in committed.enumerated() {
            guard segment.sequence == index else { throw SegmentStoreError.outOfOrder }
            try validate(segment)
        }

        let entries = try fm.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)
        for path in entries where path.lastPathComponent.hasSuffix(".pending.json") {
            let segment = try decoder.decode(Segment.self, from: Data(contentsOf: path))
            guard pendingURL(sequence: segment.sequence) == path else {
                throw SegmentStoreError.integrity(path.lastPathComponent)
            }
            let final = root.appendingPathComponent(segment.filename)
            let staging = stagingURL(sequence: segment.sequence)
            if exists(final) {
                try validate(segment)
                if segment.sequence == committed.count {
                    committed.append(segment)
                    try persist(committed, to: manifest)
                } else if !committed.contains(segment) {
                    throw SegmentStoreError.outOfOrder
                }
                if exists(staging) {
                    if try NativeFiles.digest(staging) == segment.sha256 {
                        try fm.removeItem(at: staging)
                    } else {
                        try quarantine(staging)
                    }
                }
            } else if exists(staging) {
                try quarantine(staging)
            }
            try fm.removeItem(at: path)
            try NativeFiles.sync(root)
        }
        for path in try fm.contentsOfDirectory(at: root, includingPropertiesForKeys: nil) {
            if path.lastPathComponent.hasPrefix("audio-") && path.lastPathComponent.hasSuffix(".part.m4a") {
                try quarantine(path)
            } else if path.lastPathComponent.hasPrefix("audio-"), path.pathExtension == "m4a",
                      !committed.contains(where: { $0.filename == path.lastPathComponent }) {
                throw SegmentStoreError.integrity(path.lastPathComponent)
            }
        }
        return committed
    }

    func commit(sequence: Int, startMilliseconds: Int, durationMilliseconds: Int,
                previous: [Segment], interrupt: String) throws -> Segment {
        guard sequence == previous.count else { throw SegmentStoreError.outOfOrder }
        let staging = stagingURL(sequence: sequence)
        try NativeFiles.sync(staging)
        let segment = Segment(sequence: sequence, startMilliseconds: startMilliseconds,
                              durationMilliseconds: durationMilliseconds, sha256: try NativeFiles.digest(staging))
        let pending = pendingURL(sequence: sequence)
        try persist(segment, to: pending)
        killIf("before-publish", interrupt)
        let final = root.appendingPathComponent(segment.filename)
        guard link(staging.path, final.path) == 0 else { throw SegmentStoreError.io(errno, "publish segment") }
        try NativeFiles.sync(root)
        killIf("after-link", interrupt)
        try fm.removeItem(at: staging)
        try NativeFiles.sync(root)
        killIf("after-publish", interrupt)
        try persist(previous + [segment], to: manifest)
        killIf("after-manifest", interrupt)
        try fm.removeItem(at: pending)
        try NativeFiles.sync(root)
        return segment
    }
}

func killIf(_ point: String, _ interrupt: String) {
    if point == interrupt { _ = kill(getpid(), SIGKILL) }
}
