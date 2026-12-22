import Foundation

/// A row's views of one kind, by part id (`PlacedPart`): kept across shows, so a row whose content changes updates
/// its views in place; the ones a show didn't use are hidden.
@MainActor
final class PartViews<Item: AnyObject> {
    private var items: [String: Item] = [:]
    private var used: Set<String> = []

    /// A show starts: no view is used yet.
    func begin() { used = [] }

    /// The view for part `id`: the kept one, or one `make` makes and `install` puts in place.
    func take(_ id: String, make: () -> Item, install: (Item) -> Void) -> Item {
        used.insert(id)
        if let kept = items[id] { return kept }
        let item = make()
        install(item)
        items[id] = item
        return item
    }

    /// A show ended: the views it didn't use go to `unused` (which hides them).
    func end(_ unused: (Item) -> Void) {
        for (id, item) in items where !used.contains(id) { unused(item) }
    }

    /// Each view the last show used.
    func each(_ body: (Item) -> Void) {
        for (id, item) in items where used.contains(id) { body(item) }
    }
}
