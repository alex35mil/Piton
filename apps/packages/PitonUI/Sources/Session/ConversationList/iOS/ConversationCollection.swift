#if os(iOS)
    import PitonKit
    import UIKit

    /// iOS's conversation list: a `UICollectionView` whose layout (`RowStackLayout`) stacks the rows at the heights
    /// `ConversationListController` gives it, each row a `MessageRowView`. It reports its scrolls, the user's drags and
    /// their deceleration, and its size; the controller decides the rest.
    @MainActor
    final class ConversationCollection: NSObject, UICollectionViewDataSource, UICollectionViewDelegate,
        ConversationListView
    {
        let layout = RowStackLayout()
        let view: ConversationCollectionView
        weak var list: ConversationListController? {
            didSet { layout.list = list }
        }

        override init() {
            view = ConversationCollectionView(frame: .zero, collectionViewLayout: layout)
            super.init()
            view.backgroundColor = .clear
            // The list owns its insets: the prompt box's room at the bottom (`inset(bottom:)`), none for the bars.
            view.contentInsetAdjustmentBehavior = .never
            view.showsVerticalScrollIndicator = false
            view.showsHorizontalScrollIndicator = false
            view.alwaysBounceVertical = true
            // The history's own gestures hide the keyboard (`releasesFocus`), not the list's drag.
            view.keyboardDismissMode = .none
            view.allowsSelection = false
            // Prefetching asks for rows ahead with no frame to draw them at; the list measures them itself.
            view.isPrefetchingEnabled = false
            view.register(MessageRowView.self, forCellWithReuseIdentifier: Self.cell)
            view.dataSource = self
            view.delegate = self
            view.sized = { [weak self] in self?.list?.frameChanged() }
        }

        // MARK: ConversationListView

        var scrollView: PlatformView? { view }

        var visible: CGRect {
            CGRect(origin: CGPoint(x: 0, y: view.contentOffset.y), size: view.bounds.size)
        }

        var contentHeight: CGFloat { layout.contentHeight }

        func top(of row: Int) -> CGFloat { layout.top(of: row) }

        func row(at y: CGFloat) -> Int? { layout.row(at: y) }

        func rows(in rect: CGRect) -> Range<Int> { layout.rows(in: rect) }

        func isDrawn(_ row: Int) -> Bool {
            view.cellForItem(at: IndexPath(item: row, section: 0)) != nil
        }

        func heightsChanged(_ rows: IndexSet) {
            layout.heightsChanged(from: rows.first ?? 0)
        }

        func reload() {
            layout.heightsChanged(from: 0)
            view.reloadData()
        }

        func reload(_ rows: IndexSet) {
            // The same cells take their rows' new content: their views stay (a spinner keeps turning, a text view its
            // selection).
            let paths = rows.map { IndexPath(item: $0, section: 0) }
            UIView.performWithoutAnimation { view.reconfigureItems(at: paths) }
        }

        /// The rows that stay keep their cells, so a selection in one of them stays while others arrive: `reloadData` gives
        /// rows other cells, and the one with the focus lost it.
        func update(removed: IndexSet, inserted: IndexSet, changed: IndexSet, take: () -> Void) {
            let paths = { (rows: IndexSet) in rows.map { IndexPath(item: $0, section: 0) } }
            UIView.performWithoutAnimation {
                view.performBatchUpdates {
                    take()
                    layout.heightsChanged(from: 0)
                    view.deleteItems(at: paths(removed))
                    view.insertItems(at: paths(inserted))
                }
                view.reconfigureItems(at: paths(changed))
            }
        }

        func settle() {
            UIView.performWithoutAnimation { view.layoutIfNeeded() }
        }

        /// The offset set as a property: `setContentOffset(_:animated:)` stops a flick's deceleration (and the status bar's
        /// scroll to the top), which the list's own corrections during the user's scroll must not do, and its end
        /// (`scrollViewDidEndDecelerating`) would never come.
        func scroll(to y: CGFloat) {
            view.contentOffset = CGPoint(x: 0, y: y)
        }

        /// A drag ends by its gesture turning off and on again; a flick's deceleration by setting the offset where it is,
        /// which `setContentOffset(_:animated:)` does and the property doesn't.
        func stopUserScroll() {
            if view.isDragging || view.isTracking {
                view.panGestureRecognizer.isEnabled = false
                view.panGestureRecognizer.isEnabled = true
            }
            if view.isDecelerating {
                view.setContentOffset(view.contentOffset, animated: false)
            }
        }

        func inset(bottom: CGFloat) {
            guard view.contentInset.bottom != bottom else { return }
            view.contentInset.bottom = bottom
        }

        // MARK: Collection

        func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int {
            list?.rows.count ?? 0
        }

        func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath)
            -> UICollectionViewCell
        {
            let cell = collectionView.dequeueReusableCell(withReuseIdentifier: Self.cell, for: indexPath)
            if let row = cell as? MessageRowView, let drawing = list?.drawing(indexPath.item) {
                row.show(drawing)
            }
            return cell
        }

        private static let cell = "message"

        // MARK: Scrolling

        func scrollViewDidScroll(_ scrollView: UIScrollView) {
            list?.scrolled()
        }

        func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
            list?.userScrolled(.began)
        }

        func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
            if !decelerate { list?.userScrolled(.ended) }
        }

        func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
            list?.userScrolled(.ended)
        }

        /// A tap on the status bar scrolls to the top: the user's scroll, as a drag is.
        func scrollViewShouldScrollToTop(_ scrollView: UIScrollView) -> Bool {
            list?.userScrolled(.began)
            return true
        }

        func scrollViewDidScrollToTop(_ scrollView: UIScrollView) {
            list?.userScrolled(.ended)
        }
    }

    /// The list's collection view: it says when its size changes (its first frame, a rotation, the keyboard), which
    /// moves no rows by itself.
    final class ConversationCollectionView: UICollectionView, OffersQuotes, OffersReferences {
        var quoting: QuoteOffer?
        var references: ReferenceOffer?
        var sized: (() -> Void)?
        private var size: CGSize = .zero

        override var frame: CGRect {
            didSet { noteSize() }
        }

        override var bounds: CGRect {
            didSet { noteSize() }
        }

        private func noteSize() {
            guard bounds.size != size else { return }
            size = bounds.size
            sized?()
        }
    }

    /// The rows stacked at the controller's heights (`ConversationListController.rowHeight`, the room after each
    /// included), the whole width. Their tops are summed once per change of heights, from the first row that changed.
    @MainActor
    final class RowStackLayout: UICollectionViewLayout {
        weak var list: ConversationListController?
        /// Each row's top, and the end after the last: valid up to `valid` rows.
        private var tops: [CGFloat] = [0]
        private var valid = 0

        /// Rows from `row` on changed height (or every row, from 0): their tops are summed again when next read.
        func heightsChanged(from row: Int) {
            valid = min(valid, max(row, 0))
            invalidateLayout()
        }

        private var count: Int { list?.rows.count ?? 0 }

        /// The tops, summed through every row.
        private func ensure() {
            let count = count
            if tops.count != count + 1 {
                tops = Array(tops.prefix(min(valid, count) + 1))
                valid = tops.count - 1
            }
            guard valid < count, let list else { return }
            tops.removeSubrange((valid + 1)...)
            for row in valid..<count { tops.append(tops[row] + list.rowHeight(row)) }
            valid = count
        }

        var contentHeight: CGFloat {
            ensure()
            return tops.last ?? 0
        }

        func top(of row: Int) -> CGFloat {
            ensure()
            return tops[min(max(row, 0), tops.count - 1)]
        }

        /// The row at content `y`: the last whose top is at or above it.
        func row(at y: CGFloat) -> Int? {
            ensure()
            let count = tops.count - 1
            guard count > 0, y >= 0, y < tops[count] else { return nil }
            var low = 0
            var high = count - 1
            while low < high {
                let middle = (low + high + 1) / 2
                if tops[middle] <= y { low = middle } else { high = middle - 1 }
            }
            return low
        }

        func rows(in rect: CGRect) -> Range<Int> {
            ensure()
            let count = tops.count - 1
            guard count > 0 else { return 0..<0 }
            let first = row(at: max(rect.minY, 0)) ?? (rect.minY < 0 ? 0 : count)
            let last = row(at: min(rect.maxY, tops[count] - 0.5)) ?? (count - 1)
            return first <= last ? first..<(last + 1) : 0..<0
        }

        override var collectionViewContentSize: CGSize {
            CGSize(width: collectionView?.bounds.width ?? 0, height: contentHeight)
        }

        override func layoutAttributesForElements(in rect: CGRect) -> [UICollectionViewLayoutAttributes]? {
            rows(in: rect).map { attributes(IndexPath(item: $0, section: 0)) }
        }

        override func layoutAttributesForItem(at indexPath: IndexPath) -> UICollectionViewLayoutAttributes? {
            guard indexPath.item < count else { return nil }
            return attributes(indexPath)
        }

        private func attributes(_ path: IndexPath) -> UICollectionViewLayoutAttributes {
            let attributes = UICollectionViewLayoutAttributes(forCellWith: path)
            let start = top(of: path.item)
            attributes.frame = CGRect(
                x: 0, y: start, width: collectionView?.bounds.width ?? 0, height: top(of: path.item + 1) - start)
            return attributes
        }

        /// A new width lays every row out again (the controller measures them); scrolling alone doesn't.
        override func shouldInvalidateLayout(forBoundsChange newBounds: CGRect) -> Bool {
            newBounds.width != collectionView?.bounds.width
        }

        /// Where the list is stays the controller's: UIKit's own adjustment after a change of content isn't applied.
        override func targetContentOffset(forProposedContentOffset proposedContentOffset: CGPoint) -> CGPoint {
            collectionView?.contentOffset ?? proposedContentOffset
        }
    }
#endif
