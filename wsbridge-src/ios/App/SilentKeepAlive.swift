import AVFoundation

/// Keeps the app running in the background by looping an uncompressed, silent audio file
/// (silent.caf: 60 s, 8000 Hz, mono, 8-bit PCM, no decoding needed).
///
/// The session is `.playback` + `.mixWithOthers` and the player volume is 0, so music, video
/// and calls of other apps are not affected.
final class SilentKeepAlive {
    private var player: AVAudioPlayer?
    private var observers: [NSObjectProtocol] = []

    enum KeepAliveError: Error { case missingFile }

    func start() throws {
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playback, mode: .default, options: [.mixWithOthers])
        try session.setActive(true)

        if player == nil {
            guard let url = Bundle.main.url(forResource: "silent", withExtension: "caf") else {
                throw KeepAliveError.missingFile
            }
            let p = try AVAudioPlayer(contentsOf: url)
            p.numberOfLoops = -1
            p.volume = 0.0
            p.prepareToPlay()
            player = p
        }
        player?.play()
        observeSessionEvents()
    }

    /// Restarts playback if iOS stopped it (interruption, route change, media services reset).
    func ensurePlaying() {
        guard player != nil else { return }
        if player?.isPlaying != true {
            try? AVAudioSession.sharedInstance().setActive(true)
            player?.play()
        }
    }

    func stop() {
        observers.forEach { NotificationCenter.default.removeObserver($0) }
        observers.removeAll()
        player?.stop()
        player = nil
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    private func observeSessionEvents() {
        guard observers.isEmpty else { return }
        let nc = NotificationCenter.default
        let session = AVAudioSession.sharedInstance()
        observers.append(nc.addObserver(forName: AVAudioSession.interruptionNotification,
                                        object: session, queue: .main) { [weak self] note in
            let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt ?? 0
            if AVAudioSession.InterruptionType(rawValue: raw) == .ended { self?.ensurePlaying() }
        })
        observers.append(nc.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification,
                                        object: nil, queue: .main) { [weak self] _ in
            self?.player = nil
            try? self?.start()
        })
        observers.append(nc.addObserver(forName: AVAudioSession.routeChangeNotification,
                                        object: session, queue: .main) { [weak self] _ in
            self?.ensurePlaying()
        })
    }
}
