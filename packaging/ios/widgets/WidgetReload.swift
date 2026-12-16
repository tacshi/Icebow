// Icebow's app is Rust, and WidgetKit's reload exists only in Swift. scripts/ios-widgets.sh builds
// this file into a small framework inside the app, which src/presence/widgets/ios.rs loads by name, so the
// quota widgets redraw as soon as the app writes a new snapshot instead of at their next refresh.

import WidgetKit

@_cdecl("icebow_reload_widgets")
public func icebowReloadWidgets() {
    WidgetCenter.shared.reloadTimelines(ofKind: "IcebowQuotaWidget")
}
