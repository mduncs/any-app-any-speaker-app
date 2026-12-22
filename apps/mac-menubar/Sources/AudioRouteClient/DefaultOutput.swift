import Foundation

/// V13: clicking one of this machine's outputs makes it the system default, like the OS sound menu.
/// The app passes the CoreAudio setter; everything else (snapshots, checks, previews) gets
/// `RecordingDefaultOutput`, which only remembers what it was asked.
public protocol DefaultOutputSetting: AnyObject {
    /// Makes the output with this device UID the system default output.
    func makeDefault(uid: String) throws
}

/// A setter that records each request and changes nothing.
public final class RecordingDefaultOutput: DefaultOutputSetting {
    public private(set) var requests: [String] = []
    public var failure: Error?
    public init() {}
    public func makeDefault(uid: String) throws {
        requests.append(uid)
        if let failure { throw failure }
    }
}

public extension SurfaceFacts {
    /// Only this machine's outputs are buttons, and the current default has nothing to do.
    static func canMakeDefault(_ output: Output, in state: State) -> Bool {
        output.machineId == state.thisMachineId && !output.isDefault
    }
    /// The state as it will read once the daemon notices the new default: one default per machine.
    static func markingDefault(_ output: Output, in state: State) -> State {
        var next = state
        for index in next.outputs.indices where next.outputs[index].machineId == output.machineId {
            next.outputs[index].isDefault = next.outputs[index].id == output.id
        }
        return next
    }
    /// A click on an output tile or header. Returns the state to show, or nil when the click does
    /// nothing; a refusal from the setter propagates and leaves the state alone.
    static func chooseDefault(_ output: Output, in state: State, using setter: DefaultOutputSetting) throws -> State? {
        guard canMakeDefault(output, in: state) else { return nil }
        try setter.makeDefault(uid: output.id)
        return markingDefault(output, in: state)
    }
}
