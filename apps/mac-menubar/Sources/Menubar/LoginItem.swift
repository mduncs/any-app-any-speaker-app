import Foundation
import ServiceManagement
import AudioRouteClient

/// The real "Open at login" (V17): this app as its own login item, through `SMAppService`.
/// Only `AppDelegate` creates one; the switch is off until the person turns it on.
final class MainAppLoginItem: LoginItemSetting {
    var status: LoginItemStatus {
        switch SMAppService.mainApp.status {
        case .enabled: .on
        case .requiresApproval: .needsApproval
        default: .off
        }
    }
    func set(_ on: Bool) throws {
        if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
    }
}
