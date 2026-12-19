import AVFoundation

/// The device's back camera as a stream of 480 × 640 BGRA frames for the guest's Camera app.
final class CameraFeed: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    static let shared = CameraFeed()
    static let width = 480
    static let height = 640

    private enum State { case idle, starting, running, unavailable }

    private let session = AVCaptureSession()
    private let queue = DispatchQueue(label: "dev.portquarry.camera")
    private let lock = NSLock()
    private var latest = [UInt8](repeating: 0, count: CameraFeed.width * CameraFeed.height * 4)
    private var fresh = false
    private var state = State.idle
    private var generation = 0

    /// Copies the newest frame into `target` if there is one the guest has not seen. The first
    /// call starts the camera, which is when iOS asks the user for permission.
    func copy(into target: UnsafeMutableRawPointer, capacity: Int) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        if state == .idle {
            state = .starting
            let request = generation
            AVCaptureDevice.requestAccess(for: .video) { granted in
                self.queue.async { self.configure(granted: granted, request: request) }
            }
        }
        guard fresh, capacity >= latest.count else { return false }
        latest.withUnsafeBytes { target.copyMemory(from: $0.baseAddress!, byteCount: latest.count) }
        fresh = false
        return true
    }

    func stop() {
        lock.lock()
        generation += 1
        state = .idle
        fresh = false
        queue.async {
            if self.session.isRunning { self.session.stopRunning() }
        }
        lock.unlock()
    }

    private func configure(granted: Bool, request: Int) {
        lock.lock()
        let active = request == generation
        lock.unlock()
        guard active else { return }
        var ready = false
        defer {
            lock.lock()
            if request == generation { state = ready ? .running : .unavailable }
            lock.unlock()
        }
        // For unattended checks: PQ_CAMERA=front picks the camera facing the user and PQ_CAMERA=torch
        // lights the scene, since a device lying on a desk sees nothing through its back camera.
        let choice = ProcessInfo.processInfo.environment["PQ_CAMERA"]
        let position: AVCaptureDevice.Position = choice == "front" ? .front : .back
        guard granted, let device = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: position),
              let input = try? AVCaptureDeviceInput(device: device) else { return }
        if session.inputs.isEmpty {
            session.beginConfiguration()
            session.sessionPreset = .vga640x480
            let output = AVCaptureVideoDataOutput()
            output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
            output.alwaysDiscardsLateVideoFrames = true
            output.setSampleBufferDelegate(self, queue: queue)
            guard session.canAddInput(input), session.canAddOutput(output) else {
                session.commitConfiguration()
                return
            }
            session.addInput(input)
            session.addOutput(output)
            // Portrait, as the guest holds its viewfinder.
            if let connection = output.connection(with: .video) {
                if #available(iOS 17, *) {
                    if connection.isVideoRotationAngleSupported(90) {
                        connection.videoRotationAngle = 90
                    }
                } else if connection.isVideoOrientationSupported {
                    connection.videoOrientation = .portrait
                }
            }
            session.commitConfiguration()
        }
        session.startRunning()
        if choice == "torch", device.hasTorch, (try? device.lockForConfiguration()) != nil {
            device.torchMode = .on
            device.unlockForConfiguration()
        }
        ready = session.isRunning
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer, from connection: AVCaptureConnection) {
        guard let pixels = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        CVPixelBufferLockBaseAddress(pixels, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(pixels, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddress(pixels) else { return }
        let stride = CVPixelBufferGetBytesPerRow(pixels)
        let rows = min(CVPixelBufferGetHeight(pixels), Self.height)
        let bytes = min(CVPixelBufferGetWidth(pixels), Self.width) * 4
        lock.lock()
        defer { lock.unlock() }
        guard state == .running else { return }
        latest.withUnsafeMutableBytes { target in
            for row in 0..<rows {
                memcpy(target.baseAddress! + row * Self.width * 4, base + row * stride, bytes)
            }
        }
        fresh = true
    }
}
