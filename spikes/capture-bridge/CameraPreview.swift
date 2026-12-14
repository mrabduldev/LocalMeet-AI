import AppKit
import AVFoundation

// AppKit owns the window on the main thread. All capture session changes use captureQueue.
final class CameraPreview: NSObject, NSWindowDelegate, @unchecked Sendable {
    private let session = AVCaptureSession()
    private let captureQueue = DispatchQueue(label: "dev.localmeet.preview.session")
    private var window: NSWindow?

    func run() -> Never {
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        Task { @MainActor in
            guard await AVCaptureDevice.requestAccess(for: .video) else {
                self.fail("Camera access was declined.")
            }
            self.showWindow()
            self.captureQueue.async {
                do {
                    guard let camera = AVCaptureDevice.default(for: .video) else {
                        self.fail("No default camera is available.")
                    }
                    let input = try AVCaptureDeviceInput(device: camera)
                    guard self.session.canAddInput(input) else {
                        self.fail("The camera could not be attached.")
                    }
                    self.session.addInput(input)
                    self.session.startRunning()
                } catch {
                    self.fail("Camera preview failed: \(error)")
                }
            }
        }
        app.run()
        exit(0)
    }

    private func showWindow() {
        let bounds = NSRect(x: 0, y: 0, width: 540, height: 390)
        let previewWindow = NSWindow(contentRect: bounds, styleMask: [.titled, .closable], backing: .buffered, defer: false)
        previewWindow.title = "LocalMeet Camera Framing"
        previewWindow.delegate = self
        let content = NSView(frame: bounds)
        let instruction = NSTextField(labelWithString: "Place the flashing fixture or its reflection inside this camera view.")
        instruction.frame = NSRect(x: 16, y: 355, width: 510, height: 24)
        content.addSubview(instruction)
        let imageView = NSView(frame: NSRect(x: 16, y: 16, width: 508, height: 330))
        imageView.wantsLayer = true
        let layer = AVCaptureVideoPreviewLayer(session: session)
        layer.videoGravity = .resizeAspect
        layer.frame = imageView.bounds
        imageView.layer?.addSublayer(layer)
        content.addSubview(imageView)
        previewWindow.contentView = content
        previewWindow.center()
        previewWindow.makeKeyAndOrderFront(nil)
        NSApplication.shared.activate(ignoringOtherApps: true)
        window = previewWindow
    }

    func windowWillClose(_ notification: Notification) {
        captureQueue.async {
            self.session.stopRunning()
            DispatchQueue.main.async { NSApplication.shared.terminate(nil) }
        }
    }

    private func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data((message + "\n").utf8))
        exit(5)
    }
}
