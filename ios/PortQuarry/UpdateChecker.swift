import Foundation

/// Asks the project's own site which version is current, so the launcher can say when a newer one exists.
/// The request is a plain download of the AltStore source file; it carries nothing about this device.
final class UpdateChecker: ObservableObject {
    static let shared = UpdateChecker()

    struct Update: Equatable {
        let version: String
        let notes: String
    }

    static let feed = URL(string: "https://atomsprout.com/portquarry/altstore.json")!
    static let releases = URL(string: "https://github.com/atomsprout/portquarry/releases/latest")!

    @Published private(set) var update: Update?
    private var lastCheck = Date.distantPast

    /// The version this copy reports. PQ_VERSION_OVERRIDE lets an unattended check pretend to be older.
    static var installed: String {
        ProcessInfo.processInfo.environment["PQ_VERSION_OVERRIDE"]
            ?? Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0"
    }

    /// At most once an hour; a failed request is simply tried again later.
    func check() {
        guard Date().timeIntervalSince(lastCheck) > 3600 else { return }
        lastCheck = Date()
        var request = URLRequest(url: Self.feed, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 20)
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        URLSession.shared.dataTask(with: request) { data, _, _ in
            guard let data, let found = Self.newest(in: data), Self.isNewer(found.version, than: Self.installed) else {
                DispatchQueue.main.async { self.lastCheck = data == nil ? .distantPast : self.lastCheck }
                return
            }
            DispatchQueue.main.async { self.update = found }
        }.resume()
    }

    static func newest(in data: Data) -> Update? {
        guard let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let app = (root["apps"] as? [[String: Any]])?.first,
              let version = app["version"] as? String else { return nil }
        return Update(version: version, notes: app["versionDescription"] as? String ?? "")
    }

    /// Compares dotted numbers part by part, so 0.10.0 is newer than 0.9.1.
    static func isNewer(_ candidate: String, than current: String) -> Bool {
        let left = candidate.split(separator: ".").map { Int($0) ?? 0 }
        let right = current.split(separator: ".").map { Int($0) ?? 0 }
        for index in 0..<max(left.count, right.count) {
            let (a, b) = (index < left.count ? left[index] : 0, index < right.count ? right[index] : 0)
            if a != b { return a > b }
        }
        return false
    }
}
