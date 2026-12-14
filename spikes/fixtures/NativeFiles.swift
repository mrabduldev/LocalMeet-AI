import CryptoKit
import Darwin
import Foundation

enum NativeFiles {
    static func sync(_ path: URL) throws {
        let descriptor = open(path.path, O_RDONLY)
        guard descriptor >= 0 else { throw NativeFileError.io(errno, "open for sync") }
        defer { close(descriptor) }
        guard fsync(descriptor) == 0 else { throw NativeFileError.io(errno, "fsync") }
    }

    static func digest(_ url: URL) throws -> String {
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        var hash = SHA256()
        while let bytes = try handle.read(upToCount: 128 * 1024), !bytes.isEmpty {
            hash.update(data: bytes)
        }
        return hash.finalize().map { String(format: "%02x", $0) }.joined()
    }

}

enum NativeFileError: Error { case io(Int32, String) }
