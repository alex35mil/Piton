import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// Quoting a text's selection, as the view around the text offers it.
struct QuoteOffer {
    /// Whether there's a place for a quote now.
    let isOffered: @MainActor () -> Bool
    let quote: @MainActor (Quote) -> Void

    static let title = "Quote"
}

/// A view whose texts can be quoted (the conversation's list): the text views anywhere inside it find it.
@MainActor
protocol OffersQuotes: PlatformView {
    var quoting: QuoteOffer? { get }
}

enum QuotedText {
    /// `range` of a text view's text as a quote's parts: its code by its marks, the rest as a copy gives it.
    static func parts(of text: NSAttributedString, in range: NSRange) -> [Quote.Part] {
        var parts: [Quote.Part] = []
        text.enumerateAttribute(.pitonCode, in: range) { language, range, _ in
            guard let language = language as? String else {
                text.enumerateAttribute(.pitonInlineCode, in: range) { mark, range, _ in
                    let string = CopiedText.plain(text, in: range)
                    parts.append(mark == nil ? .text(string) : .inlineCode(string))
                }
                return
            }
            var code = CopiedText.plain(text, in: range)
            let isBlock = text.attribute(.pitonEmbedded, at: range.location, effectiveRange: nil) != nil
            // Part of one line of code reads as code inside a line.
            guard isBlock || code.contains("\n") else { return parts.append(.inlineCode(code)) }
            if code.hasSuffix("\n") { code.removeLast() }
            parts.append(.code(code, language: language.isEmpty ? nil : language))
        }
        return parts
    }
}

extension TextKitView {
    /// What quotes its text: the closest view around it that offers to.
    private var quoting: QuoteOffer? {
        var view = superview
        while let current = view {
            if let list = current as? any OffersQuotes { return list.quoting }
            view = current.superview
        }
        return nil
    }

    /// What its selected text can be quoted by; nil with nothing selected, or no place for the quote.
    var selectionQuoting: (() -> Void)? {
        guard let quoting, quoting.isOffered(), let quote = selectedQuote else { return nil }
        return { quoting.quote(quote) }
    }

    private var selectedQuote: Quote? {
        #if os(macOS)
            guard let textStorage else { return nil }
            return Quote(selectedRanges.flatMap { QuotedText.parts(of: textStorage, in: $0.rangeValue) })
        #else
            return Quote(QuotedText.parts(of: textStorage, in: selectedRange))
        #endif
    }

    /// The text view with the focus in the key window: the one some text is selected in.
    static var focused: TextKitView? {
        #if os(macOS)
            NSApp?.keyWindow?.firstResponder as? TextKitView
        #else
            UIResponder.current as? TextKitView
        #endif
    }
}
