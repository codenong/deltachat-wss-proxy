import SwiftUI

struct ContentView: View {
    @ObservedObject private var c = BridgeController.shared

    var body: some View {
        NavigationView {
            Form {
                Section(header: Text("Bridge")) {
                    TextField("wss://your-domain.pages.dev/ws", text: $c.settings.url)
                        .textInputAutocapitalization(.never)
                        .disableAutocorrection(true)
                        .keyboardType(.URL)
                    SecureField("Token (optional)", text: $c.settings.token)
                    TextField("Relay id (optional)", text: $c.settings.relay)
                        .textInputAutocapitalization(.never)
                        .disableAutocorrection(true)
                    TextField("SNI / relay hostname (optional)", text: $c.settings.sni)
                        .textInputAutocapitalization(.never)
                        .disableAutocorrection(true)
                        .keyboardType(.URL)
                }
                Section(
                    header: Text("Local proxy"),
                    footer: Text("In Delta Chat: Settings → Advanced → Proxy → socks5://127.0.0.1:\(c.settings.port). "
                                 + "The proxy only listens on this device (127.0.0.1). "
                                 + "Changes apply after Stop → Start.")
                ) {
                    HStack {
                        Text("Port")
                        Spacer()
                        TextField("1080", value: $c.settings.port, format: .number.grouping(.never))
                            .keyboardType(.numberPad)
                            .multilineTextAlignment(.trailing)
                            .frame(width: 100)
                    }
                    Toggle("Start automatically", isOn: $c.settings.autostart)
                }
                Section {
                    Button(c.running ? "Stop" : "Start") {
                        if c.running { c.stop() } else { c.start() }
                    }
                    Text(c.status)
                    if c.running { Text("Open tunnels: \(c.active)") }
                    if !c.lastError.isEmpty { Text("Last error: \(c.lastError)").font(.footnote).foregroundColor(.secondary) }
                }
            }
            .navigationTitle("WsBridge")
        }
        .navigationViewStyle(.stack)
    }
}
