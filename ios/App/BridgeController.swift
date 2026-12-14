import Foundation
import Network

struct BridgeSettings: Codable, Equatable {
    var url = ""
    var token = ""
    var relay = ""
    var sni = ""
    var port = 1080
    var autostart = true

    /// `key=value` lines understood by the Rust core. Newlines are removed so that
    /// a field cannot inject other settings.
    func configText() -> String {
        func clean(_ s: String) -> String {
            s.replacingOccurrences(of: "\n", with: "")
                .replacingOccurrences(of: "\r", with: "")
                .trimmingCharacters(in: .whitespaces)
        }
        var lines = [
            "url=\(clean(url))",
            "port=\(port)",
            "buffer=4096",            // chat packets are small; keep the buffers tiny
            "keepalive_idle=45",      // TCP keepalive towards the bridge: idle 45 s ...
            "keepalive_interval=10",  // ... then a probe every 10 s
        ]
        if !clean(token).isEmpty { lines.append("token=\(clean(token))") }
        if !clean(relay).isEmpty { lines.append("relay=\(clean(relay))") }
        if !clean(sni).isEmpty { lines.append("sni=\(clean(sni))") }
        return lines.joined(separator: "\n")
    }
}

final class BridgeController: ObservableObject {
    static let shared = BridgeController()

    @Published var settings: BridgeSettings { didSet { save() } }
    @Published private(set) var running = false
    @Published private(set) var active = 0
    @Published private(set) var status = "Stopped"
    @Published private(set) var lastError = ""

    private var handle: OpaquePointer?
    private let keepAlive = SilentKeepAlive()
    private var timer: Timer?

    private let monitor = NWPathMonitor()
    private let monitorQueue = DispatchQueue(label: "wsbridge.path", qos: .utility)
    private var pathSignature = ""
    private var lastReset = Date.distantPast

    private static let defaultsKey = "settings.v1"

    private init() {
        if let data = UserDefaults.standard.data(forKey: Self.defaultsKey),
           let s = try? JSONDecoder().decode(BridgeSettings.self, from: data) {
            settings = s
        } else {
            settings = BridgeSettings()
        }
        startPathMonitor()
        DispatchQueue.main.async { [weak self] in
            guard let self = self else { return }
            if self.settings.autostart && !self.settings.url.isEmpty { self.start() }
        }
    }

    private func save() {
        if let data = try? JSONEncoder().encode(settings) {
            UserDefaults.standard.set(data, forKey: Self.defaultsKey)
        }
    }

    func start() {
        guard handle == nil else { return }
        var err = [CChar](repeating: 0, count: 256)
        let h: OpaquePointer? = settings.configText().withCString { wsbridge_start($0, &err, err.count) }
        guard let h = h else {
            status = "Error: " + String(cString: err)
            return
        }
        handle = h
        running = true
        status = "Listening on 127.0.0.1:\(wsbridge_port(h))"
        do { try keepAlive.start() } catch {
            status += " (background keep-alive failed: \(error.localizedDescription))"
        }
        timer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in self?.refresh() }
    }

    func stop() {
        timer?.invalidate()
        timer = nil
        if let h = handle { wsbridge_stop(h) }
        handle = nil
        running = false
        active = 0
        keepAlive.stop()
        status = "Stopped"
    }

    func ensureKeepAlive() {
        if running { keepAlive.ensurePlaying() }
    }

    private func refresh() {
        guard let h = handle else { return }
        active = Int(wsbridge_active(h))
        var buf = [CChar](repeating: 0, count: 256)
        wsbridge_last_error(h, &buf, buf.count)
        lastError = String(cString: buf)
    }

    /// Wi-Fi <-> cellular: drop all tunnels at once so the app reconnects on the new
    /// network instead of retrying on a dead one.
    private func startPathMonitor() {
        monitor.pathUpdateHandler = { [weak self] path in
            let first = path.availableInterfaces.first
            let signature = "\(path.status)|\(first?.type.hashValue ?? -1)|\(first?.name ?? "")"
            DispatchQueue.main.async {
                guard let self = self else { return }
                let changed = !self.pathSignature.isEmpty && self.pathSignature != signature
                self.pathSignature = signature
                guard changed, path.status == .satisfied, let h = self.handle else { return }
                if Date().timeIntervalSince(self.lastReset) > 2 {
                    self.lastReset = Date()
                    wsbridge_network_changed(h)
                }
            }
        }
        monitor.start(queue: monitorQueue)
    }
}
