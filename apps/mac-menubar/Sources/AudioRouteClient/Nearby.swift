import Foundation

/// Local sound-service snapshot. The service owns pairing and saved trust.
public struct Nearby: Codable, Equatable, Sendable {
    public let phase: String
    public let paired: Bool
    public let available: Bool
    public let tailscale: Bool
    public let peer: String?
    public let message: String
    private let code: String?

    public init(from decoder: any Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        phase = try fields.decode(String.self, forKey: .phase)
        paired = try fields.decode(Bool.self, forKey: .paired)
        available = try fields.decode(Bool.self, forKey: .available)
        tailscale = try fields.decode(Bool.self, forKey: .tailscale)
        peer = try fields.decodeIfPresent(String.self, forKey: .peer)
        message = try fields.decode(String.self, forKey: .message)
        // A malformed comparison still has to allow Cancel.
        code = try? fields.decode(String.self, forKey: .code)
    }

    // Keep all eight ASCII digits, including leading zeroes. Never coerce a number.
    public var comparison: String? {
        guard available, !paired, phase == "confirm" || phase == "waiting",
              let code, code.utf8.count == 8, code.utf8.allSatisfy({ (48...57).contains($0) }) else { return nil }
        return code
    }

    public enum Action: String, Sendable { case start, approve, cancel, forget, resume }

    public func request(_ action: Action) -> [String: String]? {
        var body = ["action": action.rawValue]
        switch action {
        case .approve:
            guard phase == "confirm", let comparison else { return nil }
            body["code"] = comparison
        case .start: guard available && !paired else { return nil }
        case .resume: guard available && paired else { return nil }
        case .forget: guard paired else { return nil }
        case .cancel: break
        }
        return body
    }
}
