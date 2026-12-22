import Foundation

/// V17: "Open at login", off until the person turns it on. The app passes the system's login
/// item; everything else gets `RecordingLoginItem`, which only remembers what it was asked.
public enum LoginItemStatus: Sendable, Equatable { case off, on, needsApproval }
public protocol LoginItemSetting: AnyObject {
    var status: LoginItemStatus { get }
    func set(_ on: Bool) throws
}
public final class RecordingLoginItem: LoginItemSetting {
    public private(set) var requests: [Bool] = []
    public private(set) var status: LoginItemStatus = .off
    public init() {}
    public func set(_ on: Bool) throws {
        requests.append(on)
        status = on ? .on : .off
    }
}
