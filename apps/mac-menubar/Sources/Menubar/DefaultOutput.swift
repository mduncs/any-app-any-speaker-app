import CoreAudio
import Foundation
import AudioRouteClient

/// The real setter (V13): the device UID the daemon reports as the output's id, translated to a
/// CoreAudio device and made the default output, which is what choosing it in the Sound menu does.
/// Only `AppDelegate` creates one; snapshots and checks use `RecordingDefaultOutput`.
final class CoreAudioDefaultOutput: DefaultOutputSetting {
    enum Failure: LocalizedError {
        case unknown, notAnOutput, refused(OSStatus)
        var errorDescription: String? {
            switch self {
            case .unknown: "That output isn’t connected to this Mac any more."
            case .notAnOutput: "macOS doesn’t allow that output to play this Mac’s sound."
            case .refused: "macOS didn’t switch this Mac’s output. Try again, or choose it in the Sound menu."
            }
        }
    }

    func makeDefault(uid: String) throws {
        let system = AudioObjectID(kAudioObjectSystemObject)
        var device = AudioObjectID(kAudioObjectUnknown)
        var size = UInt32(MemoryLayout<AudioObjectID>.size)
        var translate = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyTranslateUIDToDevice,
                                                   mScope: kAudioObjectPropertyScopeGlobal,
                                                   mElement: kAudioObjectPropertyElementMain)
        var name = uid as CFString
        let found = withUnsafeMutablePointer(to: &name) { qualifier in
            AudioObjectGetPropertyData(system, &translate, UInt32(MemoryLayout<CFString>.size), qualifier, &size, &device)
        }
        guard found == noErr, device != kAudioObjectUnknown else { throw Failure.unknown }

        // The Sound menu lists only devices that may be the default output; keep to the same set.
        var canBeDefault: UInt32 = 0
        size = UInt32(MemoryLayout<UInt32>.size)
        var allowed = AudioObjectPropertyAddress(mSelector: kAudioDevicePropertyDeviceCanBeDefaultDevice,
                                                 mScope: kAudioObjectPropertyScopeOutput,
                                                 mElement: kAudioObjectPropertyElementMain)
        guard AudioObjectGetPropertyData(device, &allowed, 0, nil, &size, &canBeDefault) == noErr, canBeDefault != 0 else {
            throw Failure.notAnOutput
        }

        var output = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyDefaultOutputDevice,
                                                mScope: kAudioObjectPropertyScopeGlobal,
                                                mElement: kAudioObjectPropertyElementMain)
        let status = AudioObjectSetPropertyData(system, &output, 0, nil, UInt32(MemoryLayout<AudioObjectID>.size), &device)
        guard status == noErr else { throw Failure.refused(status) }
    }
}
