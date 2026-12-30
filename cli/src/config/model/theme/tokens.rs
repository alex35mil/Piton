//! The design tokens: named, typed values the apps draw with instead of constants. This catalog is the only list of
//! them; each has a type, a default (usually derived from another token, so it follows the theme), and a summary.
//!
//! Sizes chain from `font.body.size`, so bigger text scales the spacing with it, and colors derive from a few base
//! colors (`color.ink`, `color.surface.base`, and each role's `fg`), so a palette can set just those. Setting a literal
//! breaks a link.
//!
//! Names: `color.<group>.<name>` for surfaces and text, `color.<role>.<variant>` for the roles (accent, success, info,
//! warning, danger; `fg`, `fill`, `on-fill`), `font.<voice>.<property>` (`body`, `mono`), `space.*`, `shape.corner` with
//! each style's sizes `corner.<style>.<size>` (`corner.round.m`) and the sizes in effect `corner.<size>`, which follow
//! the style and are never set, `control.<part or state>.<property>`; components add
//! `<component>.<part>.<state>.<property>`.
//!
//! Text sizes: `font.body.size` is the base; the text styles (`font.headline.size` and the rest) and small uppercase
//! labels (`font.label.size`) derive from it everywhere. A kind of text on one screen gets its own size token, named
//! for where it is (`session-list.card.title.size`, `conversation.message.text.size`), derived from the base, so it can
//! change alone. The built-in theme sets the Mac's a point smaller (`BUILT_IN_THEME`).
//!
//! Color tokens belong to palettes (a theme's light and dark looks); every other token belongs to the theme itself, so
//! switching between light and dark changes only colors.

use std::fmt;

/// A token's key: dot-separated lowercase parts (`color.surface.base`, `font.line-spacing`), at least two.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TokenKey(String);

impl TokenKey {
    pub fn parse(text: &str) -> Option<Self> {
        let part = |part: &str| {
            part.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        };
        let parts: Vec<&str> = text.split('.').collect();
        (parts.len() >= 2 && parts.iter().all(|p| part(p))).then(|| Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TokenKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What kind of value a token holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenType {
    /// `"#RRGGBB"` or `"#RRGGBBAA"`. Only palettes set colors.
    Color,
    /// Points.
    Length,
    Number,
    /// Families in order of preference; `system` and `system-mono` are the device's own fonts.
    FontFamily,
    FontWeight,
    /// One of the listed names: a style choice, such as `shape.corner`'s `chamfer` or `round`.
    Keyword(&'static [&'static str]),
}

impl TokenType {
    pub fn name(self) -> &'static str {
        match self {
            TokenType::Color => "color",
            TokenType::Length => "length",
            TokenType::Number => "number",
            TokenType::FontFamily => "font family",
            TokenType::FontWeight => "font weight",
            TokenType::Keyword(_) => "keyword",
        }
    }

    /// Set in a palette (colors), else in the theme.
    pub fn in_palette(self) -> bool {
        match self {
            TokenType::Color => true,
            TokenType::Length
            | TokenType::Number
            | TokenType::FontFamily
            | TokenType::FontWeight
            | TokenType::Keyword(_) => false,
        }
    }
}

/// How surfaces' corners are drawn (`shape.corner`). Each style has its own sizes (`corner.<style>.*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CornerStyle {
    /// Two corners cut at 45°.
    Chamfer,
    /// All four rounded.
    Round,
}

/// The corner style's token.
pub const CORNER_STYLE: &str = "shape.corner";

impl CornerStyle {
    pub const NAMES: [&'static str; 2] = ["chamfer", "round"];

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "chamfer" => Some(CornerStyle::Chamfer),
            "round" => Some(CornerStyle::Round),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FontWeight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

impl FontWeight {
    pub const NAMES: [&'static str; 4] = ["regular", "medium", "semibold", "bold"];

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "regular" => Some(FontWeight::Regular),
            "medium" => Some(FontWeight::Medium),
            "semibold" => Some(FontWeight::Semibold),
            "bold" => Some(FontWeight::Bold),
            _ => None,
        }
    }
}

/// How a length's or a number's value is changed in Settings: its range, how much a tap on + or − moves it, and the
/// unit after it. An expression isn't held to the range.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Amount {
    pub min: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    pub step: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<&'static str>,
}

/// The catalog's amounts are finite, so every one equals itself (a test checks).
impl Eq for Amount {}

impl Amount {
    const fn points(min: f64, step: f64) -> Self {
        Self {
            min,
            max: None,
            step,
            unit: Some("pt"),
        }
    }

    /// A share of a whole, from `min` to 1.
    const fn share(min: f64, step: f64) -> Self {
        Self {
            min,
            max: Some(1.0),
            step,
            unit: None,
        }
    }

    /// Whether `value` is in the range.
    pub fn takes(self, value: f64) -> bool {
        value >= self.min && self.max.is_none_or(|max| value <= max)
    }
}

/// A length, a point at a time.
const POINTS: Amount = Amount::points(0.0, 1.0);
/// A text size: never too small to see.
const TEXT: Amount = Amount::points(6.0, 1.0);
/// A line's or a thin bar's width, a corner that's often half a point.
const THIN: Amount = Amount::points(0.0, 0.5);
/// Letter spacing.
const TRACKING: Amount = Amount::points(0.0, 0.1);
/// The width of something as wide as a panel.
const WIDE: Amount = Amount::points(0.0, 10.0);
const OPACITY: Amount = Amount::share(0.0, 0.05);
/// A faint opacity, where a small change shows.
const TINT: Amount = Amount::share(0.0, 0.01);
/// A share of the window: never nothing.
const WINDOW_SHARE: Amount = Amount::share(0.1, 0.05);
/// A number of rows or lines: at least one.
const COUNT: Amount = Amount {
    min: 1.0,
    max: None,
    step: 1.0,
    unit: None,
};
const SECONDS: Amount = Amount {
    min: 0.2,
    max: None,
    step: 0.2,
    unit: Some("s"),
};

/// Where a token's value comes from.
#[derive(Debug, Clone, Copy)]
pub enum TokenSource {
    /// Set by a palette, a theme, or the user; else `default`, as a theme file would write it: TOML.
    Set { default: &'static str },
    /// Never set: the token named for the resolved corner style (`corner.m` is `corner.round.m` while corners are
    /// round), so references to it follow the style.
    ByCornerStyle(PerCornerStyle),
}

/// A token key for each corner style.
#[derive(Debug, Clone, Copy)]
pub struct PerCornerStyle {
    pub chamfer: &'static str,
    pub round: &'static str,
}

impl PerCornerStyle {
    pub fn get(self, style: CornerStyle) -> &'static str {
        match style {
            CornerStyle::Chamfer => self.chamfer,
            CornerStyle::Round => self.round,
        }
    }
}

/// The Settings section a token is listed in: an area of the look, named for people. Settings › Appearance lists the
/// sections in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenGroup {
    SurfacesAndText,
    RoleColors,
    CodeColors,
    Text,
    SpacingAndLayout,
    Controls,
    ListsAndCards,
    OverlaysAndMenus,
    PromptAndMessages,
    /// The colors of rows, cards, fields, toggles, menus, the prompt, and messages.
    ComponentColors,
}

impl TokenGroup {
    /// The order Settings lists the sections in: the sizes and shapes first, then the colors, which depend on the
    /// palette Settings shows.
    pub const ORDER: [TokenGroup; 10] = [
        TokenGroup::Text,
        TokenGroup::SpacingAndLayout,
        TokenGroup::Controls,
        TokenGroup::ListsAndCards,
        TokenGroup::OverlaysAndMenus,
        TokenGroup::PromptAndMessages,
        TokenGroup::SurfacesAndText,
        TokenGroup::RoleColors,
        TokenGroup::CodeColors,
        TokenGroup::ComponentColors,
    ];

    /// Its name in Settings.
    pub fn title(self) -> &'static str {
        match self {
            TokenGroup::SurfacesAndText => "Surfaces and Text",
            TokenGroup::RoleColors => "Role Colors",
            TokenGroup::CodeColors => "Code Colors",
            TokenGroup::ComponentColors => "Component Colors",
            TokenGroup::Text => "Text",
            TokenGroup::SpacingAndLayout => "Spacing and Layout",
            TokenGroup::Controls => "Controls",
            TokenGroup::ListsAndCards => "Lists and Cards",
            TokenGroup::OverlaysAndMenus => "Overlays and Menus",
            TokenGroup::PromptAndMessages => "Prompt and Messages",
        }
    }

    /// Whether its tokens are colors (a palette's), else sizes, numbers, and names (the theme's). A section is never
    /// both.
    pub fn colors(self) -> bool {
        match self {
            TokenGroup::SurfacesAndText
            | TokenGroup::RoleColors
            | TokenGroup::CodeColors
            | TokenGroup::ComponentColors => true,
            TokenGroup::Text
            | TokenGroup::SpacingAndLayout
            | TokenGroup::Controls
            | TokenGroup::ListsAndCards
            | TokenGroup::OverlaysAndMenus
            | TokenGroup::PromptAndMessages => false,
        }
    }
}

/// A token's definition.
#[derive(Debug, Clone, Copy)]
pub struct Token {
    pub key: &'static str,
    /// Where Settings lists it.
    pub group: TokenGroup,
    /// Its name in Settings, in words: "Accent Fill", not `color.accent.fill`.
    pub title: &'static str,
    pub token_type: TokenType,
    /// How a length or a number is changed; `None` for every other type.
    pub amount: Option<Amount>,
    pub source: TokenSource,
    /// What it colors or sizes, in a sentence.
    pub summary: &'static str,
    /// Whether Settings shows it under its section's Advanced fold: true for all but the tokens people change most.
    pub advanced: bool,
}

impl Token {
    /// The same token, shown in its section rather than under Advanced.
    const fn basic(self) -> Token {
        Token {
            advanced: false,
            ..self
        }
    }

    /// The same token, changed by `amount` rather than its type's own.
    const fn by(self, amount: Amount) -> Token {
        Token {
            amount: Some(amount),
            ..self
        }
    }
}

/// A type's own amount: a length is changed a point at a time. A number has none of its own: each names its (`by`).
const fn amount_of(token_type: TokenType) -> Option<Amount> {
    match token_type {
        TokenType::Length => Some(POINTS),
        TokenType::Number
        | TokenType::Color
        | TokenType::FontFamily
        | TokenType::FontWeight
        | TokenType::Keyword(_) => None,
    }
}

const fn token(
    key: &'static str,
    group: TokenGroup,
    title: &'static str,
    token_type: TokenType,
    default: &'static str,
    summary: &'static str,
) -> Token {
    Token {
        key,
        group,
        title,
        token_type,
        amount: amount_of(token_type),
        source: TokenSource::Set { default },
        summary,
        advanced: true,
    }
}

/// A corner size that follows the style: `corner.<size>` is `corner.chamfer.<size>` or `corner.round.<size>`.
const fn corner(
    key: &'static str,
    group: TokenGroup,
    title: &'static str,
    chamfer: &'static str,
    round: &'static str,
    summary: &'static str,
) -> Token {
    Token {
        key,
        group,
        title,
        token_type: Length,
        amount: amount_of(Length),
        source: TokenSource::ByCornerStyle(PerCornerStyle { chamfer, round }),
        summary,
        advanced: true,
    }
}

use TokenType::{Color, FontFamily, FontWeight as Weight, Keyword, Length, Number};

/// Every token. The defaults are Piton's Graphite look; the built-in theme sets nothing else.
pub static TOKENS: &[Token] = &[
    // Colors: palettes set them.
    token(
        "color.ink",
        TokenGroup::SurfacesAndText,
        "Ink",
        Color,
        "\"#FFFFFF\"",
        "The foreground base: text, lines, and the grid are it at lower opacity.",
    ),
    token(
        "color.surface.base",
        TokenGroup::SurfacesAndText,
        "Background",
        Color,
        "\"#272B30\"",
        "The background behind every screen.",
    ).basic(),
    token(
        "color.surface.raised",
        TokenGroup::SurfacesAndText,
        "Raised Surface",
        Color,
        "\"lighten({color.surface.base}, 3.5%)\"",
        "A step up from the base: settings panels, the prompt box, tool calls, buttons. Far enough from it to read \
         without an outline.",
    ).basic(),
    token(
        "color.surface.overlay",
        TokenGroup::SurfacesAndText,
        "Overlay Surface",
        Color,
        "\"lighten({color.surface.base}, 5.5%)\"",
        "Another step up: a box inside a panel, the agent's questions; pickers and dialogs by default.",
    ).basic(),
    token(
        "color.text.primary",
        TokenGroup::SurfacesAndText,
        "Text",
        Color,
        "\"{color.ink} @ 0.92\"",
        "Main text.",
    ).basic(),
    token(
        "color.text.secondary",
        TokenGroup::SurfacesAndText,
        "Secondary Text",
        Color,
        "\"{color.ink} @ 0.58\"",
        "Secondary text: details, output.",
    ).basic(),
    token(
        "color.text.tertiary",
        TokenGroup::SurfacesAndText,
        "Tertiary Text",
        Color,
        "\"{color.ink} @ 0.53\"",
        "Labels, hints, idle and stopped states: still 4.5:1 on every surface.",
    ),
    token(
        "color.border",
        TokenGroup::SurfacesAndText,
        "Border",
        Color,
        "\"{color.ink} @ 0.13\"",
        "Hairlines: panel borders and rules.",
    ),
    token(
        "color.separator",
        TokenGroup::SurfacesAndText,
        "Separator",
        Color,
        "\"{color.ink} @ 0.07\"",
        "Between rows on a panel (a settings section's): fainter than a border, as the system's lists draw them.",
    ),
    token(
        "color.grid",
        TokenGroup::SurfacesAndText,
        "Grid",
        Color,
        "\"{color.ink} @ 0.018\"",
        "The canvas's grid lines.",
    ),
    // Roles: each has `fg` (text, icons, borders on regular surfaces), `fill` (the background of a filled element: a
    // prominent button, a badge), and `on-fill` (text and icons on that fill). `fill` follows `fg`; `on-fill` is the
    // base surface, which reads on a bright fill in a dark palette.
    token(
        "color.accent.fg",
        TokenGroup::RoleColors,
        "Accent",
        Color,
        "\"#00F0FF\"",
        "The accent: selection, focus, primary actions, a working session.",
    ).basic(),
    token(
        "color.accent.fill",
        TokenGroup::RoleColors,
        "Accent Fill",
        Color,
        "\"{color.accent.fg}\"",
        "A filled accent element.",
    ),
    token(
        "color.accent.on-fill",
        TokenGroup::RoleColors,
        "Text on Accent Fill",
        Color,
        "\"{color.surface.base}\"",
        "Text and icons on an accent fill.",
    ),
    token(
        "color.success.fg",
        TokenGroup::RoleColors,
        "Success",
        Color,
        "\"#4DE08F\"",
        "Done: a tool's result, a finished step, added lines.",
    ).basic(),
    token(
        "color.success.fill",
        TokenGroup::RoleColors,
        "Success Fill",
        Color,
        "\"{color.success.fg}\"",
        "A filled success element.",
    ),
    token(
        "color.success.on-fill",
        TokenGroup::RoleColors,
        "Text on Success Fill",
        Color,
        "\"{color.surface.base}\"",
        "Text and icons on a success fill.",
    ),
    token(
        "color.info.fg",
        TokenGroup::RoleColors,
        "Info",
        Color,
        "\"{color.text.tertiary}\"",
        "Information: an informational notice.",
    ).basic(),
    token(
        "color.info.fill",
        TokenGroup::RoleColors,
        "Info Fill",
        Color,
        "\"{color.info.fg}\"",
        "A filled info element.",
    ),
    token(
        "color.info.on-fill",
        TokenGroup::RoleColors,
        "Text on Info Fill",
        Color,
        "\"{color.surface.base}\"",
        "Text and icons on an info fill.",
    ),
    token(
        "color.warning.fg",
        TokenGroup::RoleColors,
        "Warning",
        Color,
        "\"#FFD60A\"",
        "Needs input, host mode, a connection being retried.",
    ).basic(),
    token(
        "color.warning.fill",
        TokenGroup::RoleColors,
        "Warning Fill",
        Color,
        "\"{color.warning.fg}\"",
        "A filled warning element.",
    ),
    token(
        "color.warning.on-fill",
        TokenGroup::RoleColors,
        "Text on Warning Fill",
        Color,
        "\"{color.surface.base}\"",
        "Text and icons on a warning fill.",
    ),
    token(
        "color.danger.fg",
        TokenGroup::RoleColors,
        "Danger",
        Color,
        "\"#FF4D6E\"",
        "Errors, destructive actions, stopping, removed lines.",
    ).basic(),
    token(
        "color.danger.fill",
        TokenGroup::RoleColors,
        "Danger Fill",
        Color,
        "\"#D93556\"",
        "A filled danger element: deeper than the text red, so white on it reads at 4.5:1.",
    ),
    token(
        "color.danger.on-fill",
        TokenGroup::RoleColors,
        "Text on Danger Fill",
        Color,
        "\"#FFFFFF\"",
        "Text and icons on a danger fill.",
    ),
    token(
        "color.backdrop",
        TokenGroup::SurfacesAndText,
        "Backdrop",
        Color,
        "\"#000000CC\"",
        "Behind the Mac's image viewer, over the whole screen.",
    ),
    token(
        "color.glow",
        TokenGroup::SurfacesAndText,
        "Glow",
        Color,
        "\"#FFFFFFCC\"",
        "How much a status dot glows: its alpha is the glow's strength; transparent turns it off.",
    ),
    token(
        "color.scrim",
        TokenGroup::SurfacesAndText,
        "Scrim",
        Color,
        "\"#00000059\"",
        "Behind an overlay over the window: the command palette.",
    ),
    // Code: one color per meaning the core tags code with (`code::Meaning`). Plain code is `color.text.primary`. The
    // colors are Draftist's code theme (keywords cyan, functions soft yellow, strings olive, near-text punctuation),
    // with warm beige variables and teal modules.
    token(
        "color.syntax.keyword",
        TokenGroup::CodeColors,
        "Keywords",
        Color,
        "\"#66D9EF\"",
        "Code: keywords.",
    ).basic(),
    token(
        "color.syntax.type",
        TokenGroup::CodeColors,
        "Types",
        Color,
        "\"#FF79C6\"",
        "Code: types and constructors.",
    ).basic(),
    token(
        "color.syntax.module",
        TokenGroup::CodeColors,
        "Modules",
        Color,
        "\"#4EC9B0\"",
        "Code: module and namespace paths.",
    ),
    token(
        "color.syntax.function",
        TokenGroup::CodeColors,
        "Functions",
        Color,
        "\"#DCDCAA\"",
        "Code: functions and methods.",
    ).basic(),
    token(
        "color.syntax.variable",
        TokenGroup::CodeColors,
        "Variables",
        Color,
        "\"#E6D2B5\"",
        "Code: variables and parameters.",
    ),
    token(
        "color.syntax.property",
        TokenGroup::CodeColors,
        "Properties",
        Color,
        "\"#8EC5FF\"",
        "Code: properties, fields, and keys.",
    ),
    token(
        "color.syntax.constant",
        TokenGroup::CodeColors,
        "Constants",
        Color,
        "\"#E9889B\"",
        "Code: constants and booleans.",
    ),
    token(
        "color.syntax.number",
        TokenGroup::CodeColors,
        "Numbers",
        Color,
        "\"{color.syntax.constant}\"",
        "Code: numbers.",
    ).basic(),
    token(
        "color.syntax.string",
        TokenGroup::CodeColors,
        "Strings",
        Color,
        "\"#BDB968\"",
        "Code: strings.",
    ).basic(),
    token(
        "color.syntax.escape",
        TokenGroup::CodeColors,
        "Escapes",
        Color,
        "\"#FFB37A\"",
        "Code: escape sequences in strings.",
    ),
    token(
        "color.syntax.comment",
        TokenGroup::CodeColors,
        "Comments",
        Color,
        "\"#A4A4A4\"",
        "Code: comments.",
    ).basic(),
    token(
        "color.syntax.operator",
        TokenGroup::CodeColors,
        "Operators",
        Color,
        "\"#C8A7FF\"",
        "Code: operators.",
    ),
    token(
        "color.syntax.punctuation",
        TokenGroup::CodeColors,
        "Punctuation",
        Color,
        "\"#C5CED8\"",
        "Code: brackets and delimiters.",
    ),
    token(
        "color.syntax.tag",
        TokenGroup::CodeColors,
        "Tags",
        Color,
        "\"#FF9DAF\"",
        "Code: markup tags.",
    ),
    token(
        "color.syntax.attribute",
        TokenGroup::CodeColors,
        "Attributes",
        Color,
        "\"#E5CC7A\"",
        "Code: attributes and annotations.",
    ),
    token(
        "color.syntax.label",
        TokenGroup::CodeColors,
        "Labels",
        Color,
        "\"{color.syntax.attribute}\"",
        "Code: labels.",
    ),
    token(
        "color.syntax.heading",
        TokenGroup::CodeColors,
        "Headings",
        Color,
        "\"{color.syntax.type}\"",
        "Code: Markdown headings.",
    ),
    token(
        "color.syntax.link",
        TokenGroup::CodeColors,
        "Links",
        Color,
        "\"{color.syntax.function}\"",
        "Code: Markdown links.",
    ),
    // Type.
    token(
        "font.body.family",
        TokenGroup::Text,
        "Text Font",
        FontFamily,
        "[\"system\"]",
        "Content and titles, in order of preference; `system` is the device's font.",
    ),
    token(
        "font.mono.family",
        TokenGroup::Text,
        "Code Font",
        FontFamily,
        "[\"system-mono\"]",
        "Labels, data, and tool output; `system-mono` is the device's monospaced font.",
    ),
    token(
        "font.body.size",
        TokenGroup::Text,
        "Text Size",
        Length,
        "16",
        "Body text, scaled with Dynamic Type. Most sizes and spacing follow it.",
    ).by(TEXT),
    token(
        "font.headline.size",
        TokenGroup::Text,
        "Headline Size",
        Length,
        "\"{font.body.size} * 1.0625\"",
        "Headlines: a dialog's title.",
    ).by(TEXT),
    token(
        "font.callout.size",
        TokenGroup::Text,
        "Callout Size",
        Length,
        "\"{font.body.size} * 0.9375\"",
        "Callouts: a tool's name, a detail.",
    ).by(TEXT),
    token(
        "font.footnote.size",
        TokenGroup::Text,
        "Footnote Size",
        Length,
        "\"{font.body.size} * 0.8125\"",
        "Footnotes: data, diff lines.",
    ).by(TEXT),
    token(
        "font.caption.size",
        TokenGroup::Text,
        "Caption Size",
        Length,
        "\"{font.body.size} * 0.75\"",
        "Captions: metadata, buttons, output.",
    ).by(TEXT),
    token(
        "font.label.size",
        TokenGroup::Text,
        "Label Size",
        Length,
        "\"{font.body.size} * 0.625\"",
        "Small uppercase labels, everywhere: the session list's project headers, a card's place and state, the \
         session's widget titles, a message's sender and time, `TOOL CALLS`, menu sections; and the badges, \
         chips, and small buttons beside them.",
    ).by(TEXT),
    token(
        "session-list.card.title.size",
        TokenGroup::Text,
        "Session Card Title Size",
        Length,
        "\"{font.body.size}\"",
        "A session's name on its card in the session list, and a draft card's first line.",
    ).by(TEXT).basic(),
    token(
        "session.widget.text.size",
        TokenGroup::Text,
        "Widget Text Size",
        Length,
        "\"{font.body.size} * 0.9375\"",
        "The session's widgets: their rows' and meters' labels (Window, 5-hour, Weekly). Their values, \
         figures, and notes keep their proportion to it.",
    ).by(TEXT),
    token(
        "conversation.message.text.size",
        TokenGroup::Text,
        "Message Text Size",
        Length,
        "\"{font.body.size}\"",
        "A message's text in the conversation, its inline code included; its headings and tables keep their \
         proportion to it.",
    ).by(TEXT).basic(),
    token(
        "conversation.code.text.size",
        TokenGroup::Text,
        "Code Block Text Size",
        Length,
        "\"{font.body.size} * 0.8125\"",
        "Code in the conversation: a message's code blocks and a tool call's diff. A tool's input and output keep \
         their proportion to it.",
    ).by(TEXT).basic(),
    token(
        "menu.row.text.size",
        TokenGroup::Text,
        "Menu Text Size",
        Length,
        "\"{font.body.size} * 0.8125\"",
        "A menu's entries: a select's options, a picker's ⌘K actions, the prompt box's model choices. Their second \
         lines keep their proportion to it.",
    ).by(TEXT),
    token(
        "settings.text.size",
        TokenGroup::Text,
        "Settings Text Size",
        Length,
        "\"{font.body.size}\"",
        "Settings' rows and section list: a setting's title and its control's text. Its descriptions, values, \
         section headers, and the page's title keep their proportion to it.",
    ).by(TEXT).basic(),
    token(
        "font.line-spacing",
        TokenGroup::Text,
        "Line Spacing",
        Length,
        "\"{font.body.size} * 0.3125\"",
        "Extra space between wrapped lines in the session list and conversations.",
    ).basic(),
    token(
        "font.label.tracking",
        TokenGroup::Text,
        "Label Letter Spacing",
        Length,
        "1.6",
        "Letter spacing of small uppercase labels.",
    ).by(TRACKING),
    // Spacing.
    token(
        "space.base",
        TokenGroup::SpacingAndLayout,
        "Base Spacing",
        Length,
        "\"{font.body.size} * 0.25\"",
        "The spacing unit; the scale below follows it.",
    ).basic(),
    token(
        "space.xs",
        TokenGroup::SpacingAndLayout,
        "Extra Small Spacing",
        Length,
        "\"{space.base}\"",
        "Extra small spacing.",
    ),
    token(
        "space.s",
        TokenGroup::SpacingAndLayout,
        "Small Spacing",
        Length,
        "\"{space.base} * 2\"",
        "Small spacing.",
    ),
    token(
        "space.m",
        TokenGroup::SpacingAndLayout,
        "Medium Spacing",
        Length,
        "\"{space.base} * 3\"",
        "Medium spacing: inside a panel.",
    ),
    token(
        "space.l",
        TokenGroup::SpacingAndLayout,
        "Large Spacing",
        Length,
        "\"{space.base} * 4\"",
        "Large spacing: around a screen's content.",
    ),
    token(
        "space.xl",
        TokenGroup::SpacingAndLayout,
        "Extra Large Spacing",
        Length,
        "\"{space.base} * 6\"",
        "Extra large spacing.",
    ),
    token(
        "space.xxl",
        TokenGroup::SpacingAndLayout,
        "Largest Spacing",
        Length,
        "\"{space.base} * 8\"",
        "The largest spacing: onboarding's margins.",
    ),
    // Shape.
    token(
        CORNER_STYLE,
        TokenGroup::SpacingAndLayout,
        "Corners",
        Keyword(&CornerStyle::NAMES),
        "\"round\"",
        "How surfaces' corners are drawn: `chamfer` cuts two corners at 45°, `round` rounds all four.",
    ),
    token(
        "corner.round.l",
        TokenGroup::SpacingAndLayout,
        "Round Panels",
        Length,
        "5",
        "A panel's corner radius, when corners are round.",
    ),
    token(
        "corner.round.m",
        TokenGroup::SpacingAndLayout,
        "Round Overlays",
        Length,
        "5",
        "An overlay's corner radius (the command palette, a picker), when corners are round.",
    ),
    token(
        "corner.round.s",
        TokenGroup::SpacingAndLayout,
        "Round Controls",
        Length,
        "5",
        "A control's corner radius (buttons, fields, the composer), when corners are round.",
    ),
    token(
        "corner.chamfer.l",
        TokenGroup::SpacingAndLayout,
        "Chamfered Panels",
        Length,
        "9",
        "A panel's corner cut, when corners are chamfered.",
    ),
    token(
        "corner.chamfer.m",
        TokenGroup::SpacingAndLayout,
        "Chamfered Overlays",
        Length,
        "8",
        "An overlay's corner cut (the command palette, a picker), when corners are chamfered.",
    ),
    token(
        "corner.chamfer.s",
        TokenGroup::SpacingAndLayout,
        "Chamfered Controls",
        Length,
        "6",
        "A control's corner cut (buttons, fields, the composer), when corners are chamfered.",
    ),
    corner(
        "corner.l",
        TokenGroup::SpacingAndLayout,
        "Panel Corners",
        "corner.chamfer.l",
        "corner.round.l",
        "A panel's corners in the style in effect: the cut of a chamfer, or the radius.",
    ),
    corner(
        "corner.m",
        TokenGroup::SpacingAndLayout,
        "Overlay Corners",
        "corner.chamfer.m",
        "corner.round.m",
        "An overlay's corners in the style in effect.",
    ),
    corner(
        "corner.s",
        TokenGroup::SpacingAndLayout,
        "Control Corners",
        "corner.chamfer.s",
        "corner.round.s",
        "A control's corners in the style in effect.",
    ),
    token(
        "border.width",
        TokenGroup::SpacingAndLayout,
        "Border Width",
        Length,
        "1",
        "Hairline width.",
    ).by(THIN),
    token(
        "marker.width",
        TokenGroup::SpacingAndLayout,
        "Marker Width",
        Length,
        "2",
        "The colored bar on a panel's leading edge.",
    ).by(THIN),
    token(
        "grid.step",
        TokenGroup::SpacingAndLayout,
        "Grid Step",
        Length,
        "28",
        "The canvas grid's cell size.",
    ),
    token(
        "grid.line-width",
        TokenGroup::SpacingAndLayout,
        "Grid Line Width",
        Length,
        "0.5",
        "The canvas grid's line width.",
    ).by(THIN),
    // Controls.
    token(
        "control.padding.horizontal",
        TokenGroup::Controls,
        "Control Horizontal Padding",
        Length,
        "14",
        "Horizontal padding inside a text button.",
    ).basic(),
    token(
        "control.padding.vertical",
        TokenGroup::Controls,
        "Control Vertical Padding",
        Length,
        "8",
        "Vertical padding inside a text button.",
    ).basic(),
    token(
        "control.tracking",
        TokenGroup::Controls,
        "Control Letter Spacing",
        Length,
        "1.2",
        "Letter spacing of a text button's uppercase title.",
    ).by(TRACKING),
    token(
        "control.icon.size",
        TokenGroup::Controls,
        "Icon Button Size",
        Length,
        "38",
        "An icon button's side.",
    ),
    token(
        "control.icon.glyph",
        TokenGroup::Controls,
        "Icon Button Symbol Size",
        Length,
        "15",
        "The symbol inside an icon button.",
    ),
    token(
        "control.icon.weight",
        TokenGroup::Controls,
        "Icon Button Symbol Weight",
        Weight,
        "\"semibold\"",
        "The weight of the symbol inside an icon button.",
    ),
    token(
        "control.pressed.opacity",
        TokenGroup::Controls,
        "Pressed Opacity",
        Number,
        "0.6",
        "A control's opacity while pressed.",
    ).by(OPACITY),
    token(
        "control.disabled.opacity",
        TokenGroup::Controls,
        "Disabled Opacity",
        Number,
        "0.35",
        "A disabled control's opacity.",
    ).by(OPACITY),
    token(
        "control.small.padding.horizontal",
        TokenGroup::Controls,
        "Small Control Horizontal Padding",
        Length,
        "\"{space.s}\"",
        "Horizontal padding inside a small button.",
    ),
    token(
        "control.small.padding.vertical",
        TokenGroup::Controls,
        "Small Control Vertical Padding",
        Length,
        "\"{space.xs}\"",
        "Vertical padding inside a small button.",
    ),
    token(
        "tint.opacity",
        TokenGroup::Controls,
        "Tint Opacity",
        Number,
        "0.14",
        "How strongly a role tints a badge's or a banner's background, 0...1.",
    ).by(TINT),
    // Rows: lists, menus, pickers. Each state is layers: a zero width or a transparent color is off.
    token(
        "row.padding.horizontal",
        TokenGroup::ListsAndCards,
        "Row Horizontal Padding",
        Length,
        "\"{space.m}\"",
        "Horizontal padding inside a row.",
    )
    .basic(),
    token(
        "row.padding.vertical",
        TokenGroup::ListsAndCards,
        "Row Vertical Padding",
        Length,
        "\"{space.s}\"",
        "Vertical padding inside a row.",
    )
    .basic(),
    token(
        "row.radius",
        TokenGroup::ListsAndCards,
        "Row Corner Radius",
        Length,
        "\"max({corner.m} - {row.inset}, {corner.m} * 0.5)\"",
        "A row highlight's corners: concentric with its overlay when the gap allows, else half the overlay's.",
    ).by(THIN),
    token(
        "row.inset",
        TokenGroup::ListsAndCards,
        "Row Inset",
        Length,
        "\"{space.s}\"",
        "Space between a row's highlight and the edges of its list.",
    ),
    token(
        "row.selected.background",
        TokenGroup::ComponentColors,
        "Selected Row Background",
        Color,
        "\"{color.ink} @ 0.08\"",
        "The selected row's background: a neutral wash of the ink.",
    ).basic(),
    token(
        "row.selected.border.color",
        TokenGroup::ComponentColors,
        "Selected Row Border",
        Color,
        "\"{color.accent.fg} @ 0\"",
        "The selected row's outline.",
    ),
    token(
        "row.selected.border.width",
        TokenGroup::ListsAndCards,
        "Selected Row Border Width",
        Length,
        "0",
        "The selected row's outline width. 0: none.",
    ).by(THIN),
    token(
        "row.selected.indicator.color",
        TokenGroup::ComponentColors,
        "Selected Row Indicator",
        Color,
        "\"{color.accent.fg}\"",
        "The bar at the selected row's leading edge.",
    ),
    token(
        "row.selected.indicator.width",
        TokenGroup::ListsAndCards,
        "Selected Row Indicator Width",
        Length,
        "0",
        "That bar's width. 0: none.",
    ).by(THIN),
    token(
        "row.selected.text.color",
        TokenGroup::ComponentColors,
        "Selected Row Text",
        Color,
        "\"{color.text.primary}\"",
        "The selected row's primary line.",
    ),
    token(
        "row.hover.background",
        TokenGroup::ComponentColors,
        "Hovered Row Background",
        Color,
        "\"{color.ink} @ 0.04\"",
        "The background of the row under the pointer.",
    ).basic(),
    token(
        "row.hover.border.color",
        TokenGroup::ComponentColors,
        "Hovered Row Border",
        Color,
        "\"{color.accent.fg} @ 0\"",
        "The outline of the row under the pointer.",
    ),
    token(
        "row.hover.border.width",
        TokenGroup::ListsAndCards,
        "Hovered Row Border Width",
        Length,
        "0",
        "That outline's width. 0: none.",
    ).by(THIN),
    // Tiles: the session list's cards and the session's widgets, solid surfaces without an outline.
    token(
        "tile.background",
        TokenGroup::ComponentColors,
        "Card Background",
        Color,
        "\"lighten({color.surface.base}, 4%)\"",
        "A tile's fill: a session card, a session widget.",
    ).basic(),
    token(
        "tile.selected.background",
        TokenGroup::ComponentColors,
        "Selected Card Background",
        Color,
        "\"lighten({color.surface.base}, 8%)\"",
        "The selected tile's fill.",
    ),
    token(
        "tile.selected.indicator.color",
        TokenGroup::ComponentColors,
        "Selected Card Indicator",
        Color,
        "\"{color.accent.fg}\"",
        "The bar at the selected tile's leading edge: its only accent.",
    ),
    token(
        "tile.selected.indicator.width",
        TokenGroup::ListsAndCards,
        "Selected Card Indicator Width",
        Length,
        "\"{marker.width}\"",
        "That bar's width: the session list's project marker's, so the selected card's bar lines up with it.",
    ).by(THIN),
    token(
        "meter.normal.color",
        TokenGroup::ComponentColors,
        "Meter",
        Color,
        "\"{color.ink} @ 0.3\"",
        "A widget meter's bar while its value is in no warning or danger zone: neutral and quieter than its \
         label, so a colored bar means look here.",
    ),
    token(
        "tile.nested.background",
        TokenGroup::ComponentColors,
        "Nested Card Background",
        Color,
        "\"lighten({color.surface.base}, 1.5%)\"",
        "A parent's tile in the session list, holding its children's cards: a step deeper than a card.",
    ),
    // Text fields.
    token(
        "field.background",
        TokenGroup::ComponentColors,
        "Field Background",
        Color,
        "\"lighten({color.surface.base}, 3.5%)\"",
        "A text field's background on the page: a step from it, so the field reads by its fill (the search above a list).",
    ).basic(),
    token(
        "field.raised.background",
        TokenGroup::ComponentColors,
        "Field Background on Panel",
        Color,
        "\"darken({color.surface.raised}, 4%)\"",
        "A text field's background on a raised panel (a settings row): a step under the panel, so it reads as sunk in.",
    ),
    token(
        "field.border.color",
        TokenGroup::ComponentColors,
        "Field Border",
        Color,
        "\"{field.background}\"",
        "A text field's outline at rest: its own fill by default, so it shows none; set a color to draw one. On a raised \
         panel the field's outline is `field.raised.border.color`.",
    ),
    token(
        "field.raised.border.color",
        TokenGroup::ComponentColors,
        "Field Border on Panel",
        Color,
        "\"{field.raised.background}\"",
        "A text field's outline at rest on a raised panel: its own fill by default, so it shows none.",
    ),
    token(
        "field.focused.border.color",
        TokenGroup::ComponentColors,
        "Focused Field Border",
        Color,
        "\"{color.accent.fg} @ 0.7\"",
        "A focused text field's outline: its focus ring.",
    ),
    token(
        "field.focused.border.width",
        TokenGroup::Controls,
        "Focused Field Border Width",
        Length,
        "\"{border.width}\"",
        "The focus ring's width.",
    ).by(THIN),
    token(
        "field.placeholder.color",
        TokenGroup::ComponentColors,
        "Placeholder",
        Color,
        "\"{color.text.tertiary}\"",
        "A text field's placeholder.",
    ),
    token(
        "field.padding.horizontal",
        TokenGroup::Controls,
        "Field Horizontal Padding",
        Length,
        "\"{space.s} * 1.25\"",
        "Horizontal padding inside a text field.",
    ),
    token(
        "field.padding.vertical",
        TokenGroup::Controls,
        "Field Vertical Padding",
        Length,
        "\"{space.s}\"",
        "Vertical padding inside a text field.",
    ),
    // Keycaps: a shortcut's keys.
    token(
        "keycap.background",
        TokenGroup::ComponentColors,
        "Keycap Background",
        Color,
        "\"lighten({color.surface.raised}, 3%)\"",
        "A keycap's fill: a step over the raised surface, so it reads in a field and on a panel, without an outline.",
    ),
    token(
        "keycap.overlay.background",
        TokenGroup::ComponentColors,
        "Keycap Background in Overlay",
        Color,
        "\"{color.ink} @ 0.09\"",
        "A keycap's fill on an overlay (a picker's footer, a menu, the command palette): a tint of the foreground over \
         the surface, so it reads on the overlay and on a menu, in light and dark.",
    ),
    token(
        "keycap.border.color",
        TokenGroup::ComponentColors,
        "Keycap Border",
        Color,
        "\"{keycap.background}\"",
        "A keycap's outline: its own fill by default, so it shows none; set a color to draw one.",
    ),
    token(
        "keycap.text.color",
        TokenGroup::ComponentColors,
        "Keycap Text",
        Color,
        "\"{color.text.tertiary}\"",
        "A keycap's symbol on a page or a panel.",
    ),
    token(
        "keycap.overlay.text.color",
        TokenGroup::ComponentColors,
        "Keycap Text in Overlay",
        Color,
        "\"{color.text.secondary}\"",
        "A keycap's symbol on an overlay, where the surface under it is lighter: a step brighter, so it stays readable.",
    ),
    // Sections: a settings section's panel of rows.
    token(
        "section.border.color",
        TokenGroup::ComponentColors,
        "Section Border",
        Color,
        "\"{color.surface.raised}\"",
        "A section panel's outline where it steps up from the page: the panel's own fill by default, so it shows none \
         and the panel reads by its fill, as the system's grouped lists; set a color to draw one.",
    ),
    token(
        "keycap.padding.horizontal",
        TokenGroup::Controls,
        "Keycap Padding",
        Length,
        "\"{space.xs}\"",
        "Horizontal padding inside a keycap.",
    ),
    // Toggles and segmented controls.
    token(
        "toggle.off.background",
        TokenGroup::ComponentColors,
        "Toggle Off",
        Color,
        "\"{color.ink} @ 0.18\"",
        "A toggle's track while off.",
    ),
    token(
        "toggle.on.background",
        TokenGroup::ComponentColors,
        "Toggle On",
        Color,
        "\"{color.accent.fill}\"",
        "A toggle's track while on.",
    ),
    token(
        "toggle.knob.color",
        TokenGroup::ComponentColors,
        "Toggle Knob",
        Color,
        "\"#FFFFFF\"",
        "A toggle's knob.",
    ),
    token(
        "toggle.width",
        TokenGroup::Controls,
        "Toggle Width",
        Length,
        "34",
        "A toggle's width.",
    ),
    token(
        "toggle.height",
        TokenGroup::Controls,
        "Toggle Height",
        Length,
        "20",
        "A toggle's height.",
    ),
    token(
        "segmented.background",
        TokenGroup::ComponentColors,
        "Segmented Control Background",
        Color,
        "\"{color.surface.base}\"",
        "A segmented control's track.",
    ),
    token(
        "segmented.selected.background",
        TokenGroup::ComponentColors,
        "Selected Segment Background",
        Color,
        "\"mix({color.accent.fg}, {color.surface.base}, 20%)\"",
        "The chosen segment: tinted with the accent, so it reads as chosen on any surface the control sits on.",
    ),
    token(
        "segmented.selected.border.color",
        TokenGroup::ComponentColors,
        "Selected Segment Border",
        Color,
        "\"{color.accent.fg} @ 0.75\"",
        "The chosen segment's outline.",
    ),
    token(
        "segmented.selected.text.color",
        TokenGroup::ComponentColors,
        "Selected Segment Text",
        Color,
        "\"{color.accent.fg}\"",
        "The chosen segment's title.",
    ),
    // Overlays and toasts.
    token(
        "overlay.width",
        TokenGroup::OverlaysAndMenus,
        "Overlay Width",
        Length,
        "\"{font.body.size} * 36\"",
        "An overlay's width: the command palette, a picker.",
    ).by(WIDE).basic(),
    token(
        "overlay.background",
        TokenGroup::ComponentColors,
        "Overlay Background",
        Color,
        "\"{color.surface.overlay}\"",
        "The background of what opens over the window: the command palette, a picker, a dialog, the connection's chip.",
    ),
    token(
        "overlay.border.color",
        TokenGroup::ComponentColors,
        "Overlay Border",
        Color,
        "\"{overlay.background}\"",
        "The outline of what opens over the window (the command palette, a picker, a dialog, the connection's chip): \
         its own fill by default, so it shows none; set a color to draw one.",
    ),
    token(
        "menu.background",
        TokenGroup::ComponentColors,
        "Menu Background",
        Color,
        "\"lighten({color.surface.overlay}, 4%)\"",
        "A menu's background: a step above the picker it opens over, so its edges show.",
    )
    .basic(),
    token(
        "menu.border.color",
        TokenGroup::ComponentColors,
        "Menu Border",
        Color,
        "\"{menu.background}\"",
        "A menu's and a floating bubble's outline (a select's options, the shortcut recorder): its own fill by \
         default, so it shows none; set a color to draw one.",
    ),
    token(
        "tooltip.background",
        TokenGroup::ComponentColors,
        "Tooltip Background",
        Color,
        "\"{menu.background}\"",
        "A tooltip's fill: the menus' surface. A tooltip has no outline; its shadow sets it off.",
    ),
    token(
        "tooltip.shadow.color",
        TokenGroup::ComponentColors,
        "Tooltip Shadow",
        Color,
        "\"#00000073\"",
        "A tooltip's shadow: its alpha is the shadow's strength; transparent turns it off.",
    ),
    token(
        "tooltip.shadow.radius",
        TokenGroup::OverlaysAndMenus,
        "Tooltip Shadow Spread",
        Length,
        "\"{font.body.size} * 0.75\"",
        "How far a tooltip's shadow spreads.",
    ),
    token(
        "tooltip.shadow.y",
        TokenGroup::OverlaysAndMenus,
        "Tooltip Shadow Offset",
        Length,
        "\"{font.body.size} * 0.25\"",
        "How far down a tooltip's shadow falls.",
    ),
    token(
        "picker.rows.min",
        TokenGroup::OverlaysAndMenus,
        "Picker Minimum Rows",
        Number,
        "3",
        "A picker's list is at least this many rows tall, so a short list doesn't jump as it narrows.",
    ).by(COUNT),
    token(
        "picker.rows.max",
        TokenGroup::OverlaysAndMenus,
        "Picker Maximum Rows",
        Number,
        "10",
        "The command palette's list grows up to this many rows, within the height any picker may take; past it, it scrolls.",
    ).by(COUNT),
    token(
        "picker.height",
        TokenGroup::OverlaysAndMenus,
        "Picker Height",
        Number,
        "0.9",
        "A picker grows with its rows up to this share of the window's height, or Picker Maximum Height when that's less, its offset from the top included; past it, its list scrolls.",
    ).by(WINDOW_SHARE),
    token(
        "picker.max.height",
        TokenGroup::OverlaysAndMenus,
        "Picker Maximum Height",
        Length,
        "900",
        "The tallest a picker gets in a tall window, its offset from the top included.",
    ).by(WIDE),
    token(
        "menu.rows.max",
        TokenGroup::OverlaysAndMenus,
        "Menu Maximum Rows",
        Number,
        "8",
        "A menu grows with its entries up to this many; past it, it scrolls.",
    ).by(COUNT).basic(),
    token(
        "menu.width.min",
        TokenGroup::OverlaysAndMenus,
        "Menu Minimum Width",
        Length,
        "\"{font.body.size} * 20\"",
        "A picker's menu (⌘K, ⇧⌘K) is at least this wide.",
    ).by(WIDE),
    token(
        "menu.width.max",
        TokenGroup::OverlaysAndMenus,
        "Menu Maximum Width",
        Length,
        "\"{font.body.size} * 30\"",
        "A picker's menu grows with its widest entry up to this width; past it, entries are cut short.",
    ).by(WIDE),
    token(
        "prompt.lines.min",
        TokenGroup::PromptAndMessages,
        "Prompt Minimum Lines",
        Number,
        "2",
        "A prompt box's text is at least this many lines tall: an empty second line keeps it apart from the controls, and \
         shows there's room for more than a sentence.",
    ).by(COUNT).basic(),
    token(
        "prompt.lines.max",
        TokenGroup::PromptAndMessages,
        "Prompt Maximum Lines",
        Number,
        "10",
        "A prompt box's text grows with its lines up to this many; past it, it scrolls.",
    ).by(COUNT).basic(),
    token(
        "prompt.border.color",
        TokenGroup::ComponentColors,
        "Prompt Border",
        Color,
        "\"{color.border}\"",
        "A prompt box's outline, focused or not: a hairline, as the flag's over it, so the box doesn't compete with what's \
         selected.",
    ),
    token(
        "prompt.padding",
        TokenGroup::PromptAndMessages,
        "Prompt Padding",
        Length,
        "\"{space.s}\"",
        "Inside a prompt box: around its images, text, and controls.",
    ),
    token(
        "prompt.gap",
        TokenGroup::PromptAndMessages,
        "Prompt Gap",
        Length,
        "\"{space.m}\"",
        "Between a prompt box's images, its text, and its controls.",
    ),
    token(
        "prompt.image.size",
        TokenGroup::PromptAndMessages,
        "Prompt Image Size",
        Length,
        "\"{font.body.size} * 5\"",
        "A prompt box's image thumbnails' side.",
    ),
    token(
        "prompt.control.height",
        TokenGroup::PromptAndMessages,
        "Prompt Control Height",
        Length,
        "28",
        "The height of every control in a prompt box's buttons row: its selects and its buttons alike.",
    ),
    token(
        "prompt.control.background",
        TokenGroup::ComponentColors,
        "Prompt Control Background",
        Color,
        "\"{color.ink} @ 0.06\"",
        "A prompt box's controls' background: neutral and muted.",
    ),
    token(
        "prompt.control.text",
        TokenGroup::ComponentColors,
        "Prompt Control Text",
        Color,
        "\"{color.text.secondary}\"",
        "A prompt box's controls' text and symbols.",
    ),
    // Queued messages: the user's messages waiting for the agent, drawn as pending, not as sent.
    token(
        "queued.border.color",
        TokenGroup::ComponentColors,
        "Queued Message Border",
        Color,
        "\"{color.ink} @ 0.24\"",
        "A queued message's dashed outline.",
    ),
    token(
        "queued.border.dash",
        TokenGroup::PromptAndMessages,
        "Queued Message Dash",
        Length,
        "4",
        "The length of a queued message's outline's dashes, and of the gaps between them.",
    ),
    token(
        "queued.text.color",
        TokenGroup::ComponentColors,
        "Queued Message Text",
        Color,
        "\"{color.text.secondary}\"",
        "A queued message's text: dimmer than a sent one's.",
    ),
    token(
        "queued.paused.color",
        TokenGroup::ComponentColors,
        "Paused Queue Divider",
        Color,
        "\"{color.warning.fg}\"",
        "The queue's divider after an abort, while what waits is kept.",
    ),
    // The bell on an unread session's card, and how many a project has: red as the number on the app's icon.
    token(
        "unread.background",
        TokenGroup::ComponentColors,
        "Unread Badge",
        Color,
        "\"#FF3B30\"",
        "The bell on an unread session's card, and a project's unread count.",
    ),
    token(
        "unread.text.color",
        TokenGroup::ComponentColors,
        "Unread Badge Symbol",
        Color,
        "\"#FFFFFF\"",
        "The symbol and number on it.",
    ),
    // A flagged session's symbol, by the flag's color (`session::flag::FlagColor`). Each follows a color the palette keeps
    // readable on its surfaces already, so a theme that sets none of them reads too.
    token(
        "flag.red.color",
        TokenGroup::ComponentColors,
        "Red Flag",
        Color,
        "\"{color.danger.fg}\"",
        "The symbol of a session's red flag.",
    ),
    token(
        "flag.orange.color",
        TokenGroup::ComponentColors,
        "Orange Flag",
        Color,
        "\"mix({color.danger.fg}, {color.warning.fg}, 50%)\"",
        "The symbol of a session's orange flag.",
    ),
    token(
        "flag.yellow.color",
        TokenGroup::ComponentColors,
        "Yellow Flag",
        Color,
        "\"{color.warning.fg}\"",
        "The symbol of a session's yellow flag.",
    ),
    token(
        "flag.green.color",
        TokenGroup::ComponentColors,
        "Green Flag",
        Color,
        "\"{color.success.fg}\"",
        "The symbol of a session's green flag.",
    ),
    token(
        "flag.blue.color",
        TokenGroup::ComponentColors,
        "Blue Flag",
        Color,
        "\"{color.syntax.property}\"",
        "The symbol of a session's blue flag.",
    ),
    token(
        "flag.purple.color",
        TokenGroup::ComponentColors,
        "Purple Flag",
        Color,
        "\"{color.syntax.operator}\"",
        "The symbol of a session's purple flag.",
    ),
    token(
        "flag.gray.color",
        TokenGroup::ComponentColors,
        "Gray Flag",
        Color,
        "\"{color.text.secondary}\"",
        "The symbol of a session's gray flag.",
    ),
    // Markdown in messages.
    token(
        "markdown.code.background",
        TokenGroup::ComponentColors,
        "Inline Code Background",
        Color,
        "\"{color.ink} @ 0.12\"",
        "Inline code's fill: a wash of the ink, so it stands out on every surface and a selection shows through it.",
    ).basic(),
    token(
        "layout.panel.width",
        TokenGroup::SpacingAndLayout,
        "Side Panel Width",
        Length,
        "\"{font.body.size} * 20\"",
        "The side panel beside a session's conversation column, which holds the session's widgets.",
    ).by(WIDE),
    token(
        "layout.column.min.width",
        TokenGroup::SpacingAndLayout,
        "Conversation Minimum Width",
        Length,
        "\"{font.body.size} * 25\"",
        "The narrowest the conversation column gets beside the side panel; narrower, the panel isn't shown.",
    ).by(WIDE).basic(),
    token(
        "overlay.offset",
        TokenGroup::OverlaysAndMenus,
        "Overlay Offset",
        Length,
        "\"{space.xxl} * 2.5\"",
        "How far below the window's top an overlay sits.",
    ),
    token(
        "panel.padding",
        TokenGroup::SpacingAndLayout,
        "Floating Panel Padding",
        Length,
        "\"{space.base} * 5\"",
        "The room inside a panel over the window (the floating panel, the memory editor), from its edges to its content.",
    ),
    token(
        "toast.duration",
        TokenGroup::OverlaysAndMenus,
        "Toast Duration",
        Number,
        "2.4",
        "Seconds a toast stays before it fades.",
    ).by(SECONDS),
];

/// The token named `key`.
pub fn token_named(key: &str) -> Option<&'static Token> {
    TOKENS.iter().find(|token| token.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A color section holds colors only, and every other section none: Settings shows the color sections from the
    /// palette it's showing, after the rest.
    #[test]
    fn colors_have_their_own_sections() {
        for token in TOKENS {
            assert_eq!(
                token.group.colors(),
                token.token_type.in_palette(),
                "{} is in {}",
                token.key,
                token.group.title()
            );
            assert!(TokenGroup::ORDER.contains(&token.group));
        }
    }

    /// Every length and number says how Settings changes it, with a usable range, and nothing else does.
    #[test]
    fn every_number_has_its_amount() {
        for token in TOKENS {
            let numeric = match token.token_type {
                TokenType::Length | TokenType::Number => true,
                TokenType::Color | TokenType::FontFamily | TokenType::FontWeight | TokenType::Keyword(_) => false,
            };
            assert_eq!(token.amount.is_some(), numeric, "{}", token.key);
            if let Some(amount) = token.amount {
                assert!(amount.min.is_finite() && amount.step.is_finite() && amount.step > 0.0);
                assert!(amount.max.is_none_or(|max| max.is_finite() && max > amount.min));
            }
            if let (Some(amount), TokenSource::Set { default }) = (token.amount, token.source)
                && let Ok(value) = default.parse::<f64>()
            {
                assert!(amount.takes(value), "{}'s default is out of its range", token.key);
            }
        }
    }

    /// Settings names every token by its title: none is empty, and no two read the same.
    #[test]
    fn every_token_has_its_own_title() {
        let mut seen = std::collections::BTreeMap::new();
        for token in TOKENS {
            assert!(!token.title.trim().is_empty(), "{} has no title", token.key);
            assert!(!token.summary.trim().is_empty(), "{} has no summary", token.key);
            if let Some(other) = seen.insert(token.title, token.key) {
                panic!("{} and {other} are both titled {:?}", token.key, token.title);
            }
        }
    }
}
