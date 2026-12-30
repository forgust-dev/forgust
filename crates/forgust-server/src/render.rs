//! Server-side syntax highlighting and Markdown (architecture: Frontend). Results
//! are cached by blob ID, so the browser never ships grammars.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::{Arc, LazyLock};

use ammonia::UrlRelative;
use syntect::highlighting::{Color, FontStyle, Theme, ThemeSet};
use syntect::html::{ClassStyle, css_for_theme_with_class_style, line_tokens_to_classed_spans};
use syntect::parsing::{ParseState, ScopeStack, SyntaxDefinition, SyntaxReference, SyntaxSet, SyntaxSetBuilder};

const CLASS_STYLE: ClassStyle = ClassStyle::SpacedPrefixed { prefix: "hl-" };
/// Files longer than this are shown without highlighting.
const MAX_HIGHLIGHT_LINES: usize = 20_000;
/// What is read before some lines of a file to color them alone: enough for the comment or the
/// string they are in, within what a text full of links may ask for.
const LINES_BEFORE: usize = 300;
const BYTES_BEFORE: usize = 128 << 10;

/// The grammars syntect does not bring (TOML), in a set of their own built at first use: added to
/// its defaults, the whole set would be linked again at every start, most of a second.
static EXTRA: LazyLock<SyntaxSet> = LazyLock::new(|| {
    let mut set = SyntaxSetBuilder::new();
    // this crate's own file, which a test reads
    if let Ok(toml) = SyntaxDefinition::load_from_str(include_str!("syntaxes/TOML.sublime-syntax"), true, None) {
        set.add(toml);
    }
    set.build()
});

/// TOML's grammar, and the set it belongs to.
fn toml() -> Option<(&'static SyntaxReference, &'static SyntaxSet)> {
    EXTRA.find_syntax_by_extension("toml").map(|s| (s, &*EXTRA))
}

/// The extension whose grammar does for one that syntect's grammars leave out.
fn kin(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "xsd" | "xslt" => "xml",
        "inc" | "tpl" => "html",
        "fish" => "sh",
        "Rprofile" => "R",
        _ => return None,
    })
}

#[derive(Clone)]
pub struct Highlighter {
    syntaxes: Arc<SyntaxSet>,
    css: Arc<String>,
}

impl Default for Highlighter {
    fn default() -> Self {
        Self::new()
    }
}

/// Prefix every selector of a stylesheet (comma lists included) with `prefix`.
/// Enough for syntect's output: flat rules, comments, no at-rules.
fn scope_css(css: &str, prefix: &str) -> String {
    // drop comments: they can sit before a selector
    let mut plain = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        plain.push_str(&rest[..start]);
        rest = rest[start..].find("*/").map_or("", |end| &rest[start + end + 2..]);
    }
    plain.push_str(rest);
    let mut out = String::with_capacity(plain.len() * 2);
    for rule in plain.split_inclusive('}') {
        let Some((selectors, body)) = rule.split_once('{') else {
            out.push_str(rule);
            continue;
        };
        let scoped: Vec<String> = selectors.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| format!("{prefix} {s}")).collect();
        if scoped.is_empty() {
            continue;
        }
        out.push_str(&scoped.join(",\n"));
        out.push_str(" {");
        out.push_str(body);
        out.push('\n');
    }
    out
}

/// Italics only where the text itself asks for them (Markdown's emphasis). The light theme slants
/// comments too and the dark one does not: the same code changed its look with the theme.
fn upright(mut theme: Theme) -> Theme {
    for item in &mut theme.scopes {
        let emphasis = item.scope.selectors.iter().flat_map(|s| &s.path.scopes).any(|s| s.build_string().starts_with("markup.italic"));
        if let Some(style) = item.style.font_style.as_mut().filter(|_| !emphasis) {
            style.remove(FontStyle::ITALIC);
        }
    }
    theme
}

/// A color scheme's code: its theme, and what is behind the code there, as `web/src/styles.css` has it (a test compares).
struct Scheme {
    name: &'static str,
    theme: &'static str,
    /// A file, and a block of code in a text (`--bg`, `--bg-subtle`).
    page: [Color; 2],
    /// The lines a diff adds and removes (`--add-bg`, `--del-bg`).
    tinted: [Color; 2],
}

const fn rgb(hex: u32) -> Color {
    Color { r: (hex >> 16) as u8, g: (hex >> 8) as u8, b: hex as u8, a: 0xff }
}

const LIGHT: Scheme =
    Scheme { name: "light", theme: "InspiredGitHub", page: [rgb(0xffffff), rgb(0xfbf9f6)], tinted: [rgb(0xe9f7ef), rgb(0xfdeef0)] };
const DARK: Scheme =
    Scheme { name: "dark", theme: "base16-ocean.dark", page: [rgb(0x0d0e12), rgb(0x17191f)], tinted: [rgb(0x17301f), rgb(0x3a1c22)] };

/// How bright a color is (WCAG's relative luminance).
fn luminance(c: Color) -> f64 {
    let part = |v: u8| {
        let v = f64::from(v) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * part(c.r) + 0.7152 * part(c.g) + 0.0722 * part(c.b)
}

/// How far apart two colors are to the eye (WCAG's contrast), from 1 to 21.
fn contrast(a: Color, b: Color) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color`, no closer to what is behind it than small text can be to be read (WCAG AA, 4.5): the same hue, as
/// little darker as it takes, or lighter where what is behind it is the darker one.
fn legible(color: Color, behind: &[Color]) -> Color {
    let end = if behind.iter().all(|b| luminance(color) < luminance(*b)) { 0.0 } else { 255.0 };
    let toward = |share: f64| {
        let part = |v: u8| (f64::from(v) + (end - f64::from(v)) * share).round() as u8;
        Color { r: part(color.r), g: part(color.g), b: part(color.b), a: color.a }
    };
    (0..=50).map(|step| toward(f64::from(step) / 50.0)).find(|c| behind.iter().all(|b| contrast(*c, *b) >= 4.5)).unwrap_or(color)
}

/// A theme's stylesheet, and the colors it uses: each is a variable named after it (`--hl-dark-65737e`), which says
/// another one where something else is behind the code ([`colors_on`]). A rule with a background of its own is read
/// against that one, and says its color itself.
fn theme_css(mut theme: Theme, scheme: &Scheme) -> (String, BTreeSet<u32>) {
    for style in theme.scopes.iter_mut().map(|item| &mut item.style) {
        if let (Some(color), Some(own)) = (style.foreground, style.background) {
            style.foreground = Some(legible(color, &[own]));
        }
    }
    let css = css_for_theme_with_class_style(&upright(theme), CLASS_STYLE).unwrap_or_default();
    let (mut out, mut colors) = (String::with_capacity(css.len() * 2), BTreeSet::new());
    for rule in css.split_inclusive('}') {
        let own = rule.contains("background-color:");
        for line in rule.split_inclusive('\n') {
            let color = line.trim().strip_prefix("color: #").and_then(|c| u32::from_str_radix(c.trim_end_matches(';'), 16).ok());
            match color.filter(|_| !own) {
                Some(color) => {
                    colors.insert(color);
                    let _ = writeln!(out, " color: var(--hl-{}-{color:06x});", scheme.name);
                }
                None => out.push_str(line),
            }
        }
    }
    (out, colors)
}

/// What a scheme's colors are, over what is behind the code.
fn colors_on(scheme: &Scheme, colors: &BTreeSet<u32>, behind: &[Color]) -> String {
    colors.iter().fold(String::new(), |mut out, color| {
        let c = legible(rgb(*color), behind);
        let _ = writeln!(out, " --hl-{}-{color:06x}: #{:02x}{:02x}{:02x};", scheme.name, c.r, c.g, c.b);
        out
    })
}

impl Highlighter {
    pub fn new() -> Self {
        let syntaxes = SyntaxSet::load_defaults_newlines();
        let mut themes = ThemeSet::load_defaults().themes;
        let (mut page, mut tinted) = (String::new(), String::new());
        let mut css_of = |scheme: &Scheme| {
            let (css, colors) = themes.remove(scheme.theme).map(|t| theme_css(t, scheme)).unwrap_or_default();
            page.push_str(&colors_on(scheme, &colors, &scheme.page));
            tinted.push_str(&colors_on(scheme, &colors, &scheme.tinted));
            css
        };
        let light = css_of(&LIGHT);
        let dark = css_of(&DARK);
        // Each theme applies only in its color scheme: the one the user
        // picked, or the system's. Scoping every selector (not only the first
        // of a list) keeps a more specific rule of one theme from winning in
        // the other, e.g. near-black JSON keys on a dark background.
        let css = format!(
            "/* light (chosen) */\n{}\n@media (prefers-color-scheme: light) {{\n{}\n}}\n/* dark (chosen) */\n{}\n@media (prefers-color-scheme: dark) {{\n{}\n}}\n/* their colors, over a page, then over the lines a diff adds or removes */\n:root {{\n{page}}}\n:root .diff-line.add,\n:root .diff-line.del,\n:root .diff-line .half.add,\n:root .diff-line .half.del {{\n{tinted}}}\n",
            scope_css(&light, ":root[data-theme=light]"),
            scope_css(&light, ":root:not([data-theme=dark])"),
            scope_css(&dark, ":root[data-theme=dark]"),
            scope_css(&dark, ":root:not([data-theme=light])"),
        );
        Highlighter { syntaxes: Arc::new(syntaxes), css: Arc::new(css) }
    }

    pub fn css(&self) -> &str {
        &self.css
    }

    /// A file's grammar, and the set it belongs to.
    fn syntax_for(&self, path: &str, first_line: &str) -> (&SyntaxReference, &SyntaxSet) {
        let name = path.rsplit('/').next().unwrap_or(path);
        let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or(name);
        // TOML, and the lock files written in it
        if (ext == "toml" || matches!(name, "Cargo.lock" | "poetry.lock" | "uv.lock" | "pdm.lock"))
            && let Some(found) = toml()
        {
            return found;
        }
        let special = match name {
            "Dockerfile" | "Containerfile" => self.syntaxes.find_syntax_by_name("Dockerfile"),
            "Makefile" | "GNUmakefile" => self.syntaxes.find_syntax_by_name("Makefile"),
            _ => None,
        };
        let syntax = special
            .or_else(|| self.syntaxes.find_syntax_by_extension(ext))
            .or_else(|| self.syntaxes.find_syntax_by_extension(kin(ext)?))
            .or_else(|| self.syntaxes.find_syntax_by_first_line(first_line))
            .unwrap_or_else(|| self.syntaxes.find_syntax_plain_text());
        (syntax, &self.syntaxes)
    }

    pub fn language(&self, path: &str, first_line: &str) -> String {
        self.syntax_for(path, first_line).0.name.clone()
    }

    /// The grammar a fenced block names (```rust, ```sh, ```ts): by its name or an extension,
    /// as people write them; none for one it does not know, or that says it is plain.
    fn syntax_for_lang(&self, lang: &str) -> Option<(&SyntaxReference, &SyntaxSet)> {
        let lang = lang.trim().to_ascii_lowercase();
        let token = match lang.as_str() {
            "" | "text" | "txt" | "plain" | "plaintext" | "mermaid" | "math" => return None,
            l if l.starts_with("suggestion") => return None,
            "toml" => return toml(),
            "sh" | "shell" | "console" | "zsh" | "bash" | "shellscript" => "bash",
            "dockerfile" | "containerfile" => "Dockerfile",
            "golang" => "go",
            "py" | "python3" => "python",
            "rs" => "rust",
            l => kin(l).unwrap_or(l),
        };
        let syntax = self
            .syntaxes
            .find_syntax_by_token(token)
            .or_else(|| self.syntaxes.find_syntax_by_name(token))
            .filter(|s| s.name != "Plain Text")?;
        Some((syntax, &self.syntaxes))
    }

    /// A fenced block's code (```rust), highlighted as the file views are; none when its
    /// language is not known (or none given), and it stays plain.
    pub fn highlight_block(&self, lang: &str, code: &str) -> Option<String> {
        let (syntax, set) = self.syntax_for_lang(lang)?;
        classed_html(syntax, set, code)
    }
    /// One HTML string per line; spans never cross line boundaries.
    pub fn highlight_lines(&self, path: &str, text: &str) -> Vec<String> {
        let first = text.lines().next().unwrap_or("");
        let (syntax, set) = self.syntax_for(path, first);
        lines_in(syntax, set, text)
    }

    /// `count` lines of a file from its line `first` (1 is the top), as [`Self::highlight_lines`]
    /// gives them, without reading the whole file.
    pub fn highlight_range(&self, path: &str, text: &str, first: usize, count: usize) -> Vec<String> {
        let (syntax, set) = self.syntax_for(path, text.lines().next().unwrap_or(""));
        let top = first.saturating_sub(1);
        let lines: Vec<&str> = text.lines().skip(top).take(count).collect();
        let start = top.saturating_sub(LINES_BEFORE);
        let mut before: Vec<&str> = text.lines().skip(start).take(top - start).collect();
        if before.iter().map(|l| l.len()).sum::<usize>() > BYTES_BEFORE {
            before.clear();
        }
        let read = before.iter().chain(&lines).flat_map(|l| [*l, "\n"]).collect::<String>();
        let mut out: Vec<String> = lines_in(syntax, set, &read).into_iter().skip(before.len()).take(lines.len()).collect();
        // (an empty last line is left out there)
        out.resize(lines.len(), String::new());
        out
    }
}

/// One HTML string per line of `text`, colored by `syntax` where it can be.
fn lines_in(syntax: &SyntaxReference, set: &SyntaxSet, text: &str) -> Vec<String> {
    let html = if syntax.name == "Plain Text" { None } else { classed_html(syntax, set, text) };
    html.map_or_else(|| text.lines().map(escape_html).collect(), |h| split_html_lines(&h))
}

/// `text` in `syntax`'s classed spans (`set`: the one it belongs to); none when it is too long, or
/// does not parse.
fn classed_html(syntax: &SyntaxReference, set: &SyntaxSet, text: &str) -> Option<String> {
    if text.lines().count() > MAX_HIGHLIGHT_LINES {
        return None;
    }
    // Parsed whole, then written: a line can change how the ones before it read (TSX's generics and tags),
    // which syntect's own ClassedHTMLGenerator leaves out, to fail further down.
    let mut state = ParseState::new(syntax);
    let mut parsed = Vec::new();
    for line in syntect::util::LinesWithEndings::from(text) {
        let output = state.parse_line(line, set).ok()?;
        parsed.push((line, output.ops));
        for (number, ops) in output.replayed {
            parsed.get_mut(number.checked_sub(1)?)?.1 = ops;
        }
    }
    let (mut html, mut stack, mut open) = (String::with_capacity(text.len() * 4), ScopeStack::new(), 0);
    for (line, ops) in parsed {
        let (spans, opened) = line_tokens_to_classed_spans(line, &ops, CLASS_STYLE, &mut stack).ok()?;
        html.push_str(&spans);
        open += opened;
    }
    for _ in 0..open {
        html.push_str("</span>");
    }
    Some(html)
}

/// Split highlighted HTML into self-contained lines, closing spans at the end of
/// each line and reopening them on the next.
fn split_html_lines(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut open: Vec<String> = Vec::new();
    for raw in html.split('\n') {
        let mut line = open.concat();
        let mut i = 0;
        while i < raw.len() {
            let rest = &raw[i..];
            if rest.starts_with("<span") {
                let end = rest.find('>').map(|e| e + 1).unwrap_or(rest.len());
                open.push(rest[..end].to_string());
                line.push_str(&rest[..end]);
                i += end;
            } else if rest.starts_with("</span>") {
                open.pop();
                line.push_str("</span>");
                i += 7;
            } else {
                // text up to the next tag (always take the first char: a stray `<`)
                let first = rest.chars().next().map_or(1, char::len_utf8);
                let next = rest[first..].find('<').map(|n| n + first).unwrap_or(rest.len());
                line.push_str(&rest[..next]);
                i += next;
            }
        }
        for _ in 0..open.len() {
            line.push_str("</span>");
        }
        out.push(line);
    }
    // the generator ends with a newline: drop the empty trailing line
    if out.last().is_some_and(|l| strip_tags(l).is_empty()) {
        out.pop();
    }
    out
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "svg", "webp", "bmp", "ico", "avif"];

pub fn is_image(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, e)| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

pub fn is_markdown(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".md") || p.ends_with(".markdown") || p.ends_with(".mdown")
}

/// Images from other sites go through this server (`/-/image/<sig>/<url>`), so
/// viewers' addresses and cookies-free requests never reach the image's host,
/// and the page can forbid third-party images (CSP). The signature keeps the
/// proxy from serving URLs nobody wrote.
#[derive(Clone)]
pub struct ImageProxy {
    secrets: crate::crypto::SecretBox,
    /// `external_url`: images on this instance are not proxied.
    own: String,
}

impl ImageProxy {
    pub fn new(secrets: crate::crypto::SecretBox, external_url: &str) -> Self {
        ImageProxy { secrets, own: external_url.trim_end_matches('/').to_string() }
    }

    fn msg(url: &str) -> String {
        format!("image-proxy:{url}")
    }

    pub fn path(&self, url: &str) -> String {
        use base64::Engine;
        format!("/-/image/{}/{}", self.secrets.sign(&Self::msg(url)), base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(url))
    }

    /// The URL a proxy path carries, when its signature is ours.
    pub fn verify(&self, sig: &str, encoded: &str) -> Option<String> {
        use base64::Engine;
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded).ok()?;
        let url = String::from_utf8(raw).ok()?;
        self.secrets.verify(&Self::msg(&url), sig).then_some(url)
    }

    /// The proxy path of an image's address as written (`//host/x.png` is https); none for
    /// one that does not go through it.
    fn proxied(&self, url: &str) -> Option<String> {
        self.wants(url).then(|| if url.starts_with("//") { self.path(&format!("https:{url}")) } else { self.path(url) })
    }

    fn wants(&self, src: &str) -> bool {
        let lower = src.to_ascii_lowercase();
        (lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("//"))
            && !(src.starts_with(&self.own) && src[self.own.len()..].starts_with('/'))
    }
}

/// The classes comrak gives alerts (`markdown-alert markdown-alert-note`, its title).
const ALERT_CLASSES: &[&str] = &[
    "markdown-alert markdown-alert-note",
    "markdown-alert markdown-alert-tip",
    "markdown-alert markdown-alert-important",
    "markdown-alert markdown-alert-warning",
    "markdown-alert markdown-alert-caution",
    "markdown-alert-title",
];

/// What a Markdown render may use besides its text.
#[derive(Clone, Copy, Default)]
pub struct MarkdownExtras<'a> {
    /// Images from other sites go through it.
    pub images: Option<&'a ImageProxy>,
    /// Fenced code is highlighted with it, as the file views are.
    pub code: Option<&'a Highlighter>,
}

/// A fenced block's code (```rust) highlighted by [`Highlighter`]; one in a language it does
/// not know stays plain.
struct FencedCode<'a>(&'a Highlighter);

impl comrak::adapters::SyntaxHighlighterAdapter for FencedCode<'_> {
    fn write_highlighted(&self, out: &mut dyn std::fmt::Write, h: &comrak::adapters::SyntaxHighlightMeta<'_>) -> std::fmt::Result {
        let lang = Some(h.lang).filter(|l| !l.is_empty());
        match lang.and_then(|l| self.0.highlight_block(l, h.code)) {
            Some(html) => out.write_str(&html),
            None => out.write_str(&escape_html(h.code)),
        }
    }

    fn write_pre_tag(
        &self,
        out: &mut dyn std::fmt::Write,
        _: &comrak::adapters::SyntaxHighlightMeta<'_>,
        attributes: std::collections::BTreeMap<&str, std::borrow::Cow<'_, str>>,
    ) -> std::fmt::Result {
        write_tag(out, "pre", attributes)
    }

    fn write_code_tag(
        &self,
        out: &mut dyn std::fmt::Write,
        _: &comrak::adapters::SyntaxHighlightMeta<'_>,
        attributes: std::collections::BTreeMap<&str, std::borrow::Cow<'_, str>>,
    ) -> std::fmt::Result {
        write_tag(out, "code", attributes)
    }
}

/// An opening tag with its attributes, in a steady order (comrak gives them sorted).
fn write_tag(
    out: &mut dyn std::fmt::Write,
    tag: &str,
    attributes: std::collections::BTreeMap<&str, std::borrow::Cow<'_, str>>,
) -> std::fmt::Result {
    write!(out, "<{tag}")?;
    for (name, value) in attributes {
        write!(out, " {name}=\"{}\"", escape_html(&value))?;
    }
    out.write_str(">")
}

/// The theme a GitHub README's image is for (`logo.png#gh-dark-mode-only`): kept at the end of
/// its address wherever it goes, for the page to show the one of its theme.
const THEME_ONLY: &[&str] = &["#gh-dark-mode-only", "#gh-light-mode-only"];

/// What every id of a rendered text starts with, as on GitHub.
const USER_CONTENT: &str = "user-content-";

/// GitHub-flavored Markdown → sanitized HTML. Relative links resolve against the
/// file's directory: images to raw files, other links to the blob view.
pub fn markdown(source: &str, project_url: &str, git_ref: &str, dir: &str) -> String {
    markdown_with(source, project_url, git_ref, dir, MarkdownExtras::default())
}

/// [`markdown`], with images from other sites sent through `extras.images`, and fenced code
/// highlighted with `extras.code`.
///
/// The HTML a README holds is kept as GitHub keeps it, sanitized: a centred logo
/// (`<p align="center">`), an image for each theme (`<picture>`), `<details>`, `<kbd>`, `<sub>`,
/// tables; never a script, a style, an event handler or another site's frame.
pub fn markdown_with(source: &str, project_url: &str, git_ref: &str, dir: &str, extras: MarkdownExtras) -> String {
    let mut opts = comrak::Options::default();
    opts.extension.table = true;
    opts.extension.strikethrough = true;
    opts.extension.autolink = true;
    opts.extension.tasklist = true;
    opts.extension.footnotes = true;
    opts.extension.header_id_prefix = Some(USER_CONTENT.into());
    // `> [!NOTE]` and friends (GitHub's and GitLab's alerts)
    opts.extension.alerts = true;
    // `$x^2$`, `$$...$$`, `` $`x`$ `` and ```math: marked here, typeset in the browser
    opts.extension.math_dollars = true;
    opts.extension.math_code = true;
    // `:tada:` and the other emoji shortcodes, as on GitLab and GitHub
    opts.extension.shortcodes = true;
    // the HTML written in a README (a centred logo, a picture, a fold): ammonia keeps what is safe
    opts.render.r#unsafe = true;
    let html = markdown_html(source, &opts, extras.code);

    let rewrite = LinkRewriter {
        base_dir: if dir.is_empty() { String::new() } else { format!("{dir}/") },
        project_url: project_url.trim_end_matches('/').to_string(),
        git_ref: git_ref.to_string(),
    };
    // a `<source>`'s `srcset`: ammonia resolves its addresses in the repository as an `<img>`'s,
    // after the filter below, which sends other sites' images through the proxy
    let proxy = extras.images.cloned();
    let headings = ["h1", "h2", "h3", "h4", "h5", "h6"];
    let mut builder = ammonia::Builder::default();
    builder
        .url_relative(UrlRelative::Custom(Box::new(rewrite)))
        .add_generic_attributes(&["id"])
        // a README's own ids (`<a id="install">`) never clash with the page's: they read
        // `user-content-install`, as a heading's do, and its links find them in the browser
        .id_prefix(Some(USER_CONTENT))
        // a task list's box, and nothing else: never a field to type in
        .add_tag_attributes("input", &["type", "checked", "disabled"])
        .set_tag_attribute_value("input", "type", "checkbox")
        .set_tag_attribute_value("input", "disabled", "")
        .add_tags(&["input", "picture", "source"])
        // a heading's link to itself (`class="anchor"`, named for screen readers), and an
        // anchor by name, prefixed as ids are
        .add_tag_attributes("a", &["class", "aria-label", "name"])
        // a fenced block's language (`language-rust`, `language-suggestion:-1+2`):
        // nothing else, and only plain characters
        .add_tag_attributes("code", &["class", "data-math-style"])
        // the highlighter's classes (`hl-keyword`), and math
        .add_tag_attributes("span", &["class", "data-math-style"])
        .add_tag_attributes("div", &["class", "align"])
        .add_tag_attributes("p", &["class", "align"])
        .add_tag_attributes("source", &["srcset", "media", "type", "width", "height"])
        .add_tag_attributes("details", &["open"]);
    for h in headings {
        builder.add_tag_attributes(h, &["align"]);
    }
    builder
        .attribute_filter(move |el, attr, value| {
            if el == "img"
                && attr == "src"
                && let Some(px) = &proxy
                // the theme it is for stays at the end of its address
                && let (url, only) = THEME_ONLY.iter().find_map(|t| value.strip_suffix(t).map(|u| (u, *t))).unwrap_or((value, ""))
                && let Some(path) = px.proxied(url)
            {
                return Some(format!("{path}{only}").into());
            }
            if el == "source" && attr == "srcset" {
                return srcset(value, proxy.as_ref()).map(Into::into);
            }
            // only the media of a theme (`(prefers-color-scheme: dark)`); a source for any other
            // (a width, print) never applies, rather than always: the `<img>` shows instead
            if el == "source" && attr == "media" {
                return Some(color_scheme(value).map_or("not all".into(), |s| format!("(prefers-color-scheme: {s})").into()));
            }
            if el == "source" && attr == "type" {
                return value.starts_with("image/").then(|| value.into());
            }
            if attr == "align" {
                let a = value.trim().to_ascii_lowercase();
                return matches!(a.as_str(), "left" | "center" | "right" | "justify").then(|| a.into());
            }
            if el == "a" && attr == "class" {
                return (value == "anchor").then(|| value.into());
            }
            if el == "a" && attr == "name" {
                return Some(if value.starts_with(USER_CONTENT) { value.into() } else { format!("{USER_CONTENT}{value}").into() });
            }
            // alerts: their own classes only
            if (el == "div" || el == "p") && attr == "class" {
                return ALERT_CLASSES.contains(&value).then(|| value.into());
            }
            // highlighted code: the highlighter's classes only
            if el == "span" && attr == "class" {
                let ok = value.split_whitespace().all(|c| c.strip_prefix("hl-").is_some_and(|n| !n.is_empty()));
                return ok.then(|| value.into());
            }
            if attr == "data-math-style" {
                return matches!(value, "inline" | "display").then(|| value.into());
            }
            if el == "code" && attr == "class" {
                let ok = value.strip_prefix("language-").is_some_and(|l| {
                    !l.is_empty() && l.len() <= 64 && l.chars().all(|c| c.is_ascii_alphanumeric() || "_+-:.#".contains(c))
                });
                return ok.then(|| value.into());
            }
            Some(value.into())
        })
        .clean(&html)
        .to_string()
}

/// A `<source>`'s `srcset` (`dark.png 1x, dark@2x.png 2x`): other sites' images through `images`,
/// the repository's kept as written (ammonia resolves them after), each size kept; none when one
/// is not an image's address (a script's, data).
fn srcset(value: &str, images: Option<&ImageProxy>) -> Option<String> {
    let mut out = Vec::new();
    let mut rest = value;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if rest.is_empty() {
            break;
        }
        // an address runs to the next space, its own commas included (`badge/a,b.svg 1x`); a
        // comma ends the image only at the end of its address, or after its size
        let (url, after) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
        let (url, size) = if url.ends_with(',') {
            rest = after;
            (url.trim_end_matches(','), "")
        } else {
            let (size, next) = after.split_once(',').unwrap_or((after, ""));
            rest = next;
            (url, size.trim())
        };
        let lower = url.to_ascii_lowercase();
        let resolved = if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("//") {
            images.and_then(|px| px.proxied(url)).unwrap_or_else(|| url.to_string())
        } else if url.contains(':') || url.is_empty() {
            // `javascript:`, `data:`: no image of the repository's
            return None;
        } else {
            url.to_string()
        };
        out.push(if size.is_empty() { resolved } else { format!("{resolved} {size}") });
    }
    (!out.is_empty()).then(|| out.join(", "))
}

/// The colour scheme a `<source>`'s media asks for (`(prefers-color-scheme: dark)`); none for
/// any other media.
fn color_scheme(media: &str) -> Option<&'static str> {
    let compact: String = media.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    match compact.as_str() {
        "(prefers-color-scheme:dark)" => Some("dark"),
        "(prefers-color-scheme:light)" => Some("light"),
        _ => None,
    }
}

/// comrak's HTML, with one rule more for `$x$` math than Pandoc's: a closing `$`
/// glued to a word (`http://$HOST`, a shell's `$VAR`) does not close it. Such a span's
/// opening `$` is escaped and the source parsed again, so the text keeps its own
/// Markdown (`**http://$A** and **http://$B**` stays bold, not one math span). Fenced code is
/// highlighted with `code`.
fn markdown_html(source: &str, opts: &comrak::Options, code: Option<&Highlighter>) -> String {
    use comrak::nodes::NodeValue;
    let mut src = std::borrow::Cow::Borrowed(source);
    // each pass escapes every bad span; a few passes undo the chains a new one makes
    for pass in 0.. {
        let arena = comrak::Arena::new();
        let root = comrak::parse_document(&arena, &src, opts);
        let line_starts: Vec<usize> = std::iter::once(0).chain(src.match_indices('\n').map(|(i, _)| i + 1)).collect();
        let mut escapes: Vec<usize> = root
            .descendants()
            .filter(|node| {
                let NodeValue::Math(m) = &node.data().value else { return false };
                let glued = node.next_sibling().is_some_and(|next| match &next.data().value {
                    NodeValue::Text(t) => t.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_'),
                    _ => false,
                });
                m.dollar_math && !m.display_math && glued
            })
            .filter_map(|node| {
                let start = node.data().sourcepos.start;
                let at = line_starts.get(start.line.checked_sub(1)?)? + start.column.checked_sub(1)?;
                // a position off the `$` (a source comrak changed): leave that span
                (src.as_bytes().get(at) == Some(&b'$')).then_some(at)
            })
            .collect();
        if escapes.is_empty() || pass == 4 {
            let fenced = code.map(FencedCode);
            let mut plugins = comrak::options::Plugins::default();
            plugins.render.codefence_syntax_highlighter = fenced.as_ref().map(|f| f as &dyn comrak::adapters::SyntaxHighlighterAdapter);
            let mut out = String::new();
            comrak::format_html_with_plugins(root, opts, &mut out, &plugins).expect("writing to a String cannot fail");
            return out;
        }
        escapes.sort_unstable();
        let s = src.to_mut();
        for at in escapes.into_iter().rev() {
            s.insert(at, '\\');
        }
    }
    unreachable!()
}

// ------------------------------------------------------------------ references (M6)

/// `@user`, `#12` and `!45` written in a text (code included: a lookup of a few
/// extra names is harmless; linking skips code).
#[derive(Debug, Default, PartialEq)]
pub struct Refs {
    pub users: Vec<String>,
    pub issues: Vec<i64>,
    pub mrs: Vec<i64>,
}

fn ref_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    // a reference starts the text or follows something that is not part of a
    // word, a path, an entity (`&#39;`) or another reference
    RE.get_or_init(|| {
        regex::Regex::new(r"(?:^|[^\w&/#!@.\-])(?:@([A-Za-z0-9_][A-Za-z0-9_.\-]*[A-Za-z0-9_]|[A-Za-z0-9_])|([#!])(\d{1,9}))\b").unwrap()
    })
}

pub fn find_refs(text: &str) -> Refs {
    let mut r = Refs::default();
    for c in ref_re().captures_iter(text) {
        if let Some(u) = c.get(1) {
            let u = u.as_str().to_ascii_lowercase();
            if !r.users.contains(&u) {
                r.users.push(u);
            }
        } else if let (Some(kind), Some(n)) = (c.get(2), c.get(3).and_then(|n| n.as_str().parse::<i64>().ok())) {
            let list = if kind.as_str() == "#" { &mut r.issues } else { &mut r.mrs };
            if !list.contains(&n) {
                list.push(n);
            }
        }
    }
    r
}

/// What references point at, looked up for one text.
#[derive(Debug, Default)]
pub struct RefTargets {
    /// `/group/project`
    pub project_url: String,
    /// lowercase username → display name
    pub users: std::collections::HashMap<String, String>,
    /// iid → (title, state)
    pub issues: std::collections::HashMap<i64, (String, String)>,
    pub mrs: std::collections::HashMap<i64, (String, String)>,
    /// Merge requests `#45` names: written on a forge where issues and pull requests share their
    /// numbers.
    pub numbered: std::collections::HashMap<i64, (String, String)>,
}

/// References a Markdown text makes in prose: not in code, not in links.
pub fn refs_in_prose(source: &str) -> Refs {
    let html = markdown(source, "", "HEAD", "");
    let mut text = String::new();
    each_prose_text(&html, |t| {
        text.push_str(t);
        text.push('\n');
    });
    find_refs(&text)
}

/// Calls `f` with each run of text outside tags and outside `<a>`, `<code>`, `<pre>`.
fn each_prose_text(html: &str, mut f: impl FnMut(&str)) {
    let mut skip = 0usize;
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix('<') {
            let end = stripped.find('>').map(|i| i + 2).unwrap_or(rest.len());
            let tag = &rest[..end];
            let name: String = tag
                .trim_start_matches(['<', '/'])
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            if matches!(name.as_str(), "a" | "code" | "pre") {
                if tag.starts_with("</") {
                    skip = skip.saturating_sub(1);
                } else if !tag.ends_with("/>") {
                    skip += 1;
                }
            }
            rest = &rest[end..];
            continue;
        }
        let end = rest.find('<').unwrap_or(rest.len());
        if skip == 0 {
            f(&rest[..end]);
        }
        rest = &rest[end..];
    }
}

/// Turn references into links in sanitized HTML: text outside `<a>`, `<code>`
/// and `<pre>` only, and only references that exist.
pub fn link_refs(html: &str, t: &RefTargets) -> String {
    if t.users.is_empty() && t.issues.is_empty() && t.mrs.is_empty() && t.numbered.is_empty() {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len() + 64);
    let mut skip = 0usize; // inside a, code or pre
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix('<') {
            let end = stripped.find('>').map(|i| i + 2).unwrap_or(rest.len());
            let tag = &rest[..end];
            let name: String = tag
                .trim_start_matches(['<', '/'])
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            if matches!(name.as_str(), "a" | "code" | "pre") {
                if tag.starts_with("</") {
                    skip = skip.saturating_sub(1);
                } else if !tag.ends_with("/>") {
                    skip += 1;
                }
            }
            out.push_str(tag);
            rest = &rest[end..];
            continue;
        }
        let end = rest.find('<').unwrap_or(rest.len());
        let text = &rest[..end];
        if skip > 0 {
            out.push_str(text);
        } else {
            out.push_str(&link_text(text, t));
        }
        rest = &rest[end..];
    }
    out
}

fn link_text(text: &str, t: &RefTargets) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for c in ref_re().captures_iter(text) {
        let (start, end, link) = if let Some(u) = c.get(1) {
            let Some(name) = t.users.get(&u.as_str().to_ascii_lowercase()) else { continue };
            let link = format!(r#"<a href="/{0}" class="gfm-ref user-mention" title="{1}">@{0}</a>"#, u.as_str(), escape_html(name));
            (u.start() - 1, u.end(), link)
        } else {
            let (Some(kind), Some(n)) = (c.get(2), c.get(3)) else { continue };
            let iid: i64 = n.as_str().parse().unwrap_or(0);
            let (issue, mr) = if kind.as_str() == "#" { (t.issues.get(&iid), t.numbered.get(&iid)) } else { (None, t.mrs.get(&iid)) };
            let issue = issue.map(|i| (i, "issues", "ref-issue"));
            let Some(((title, state), path, class)) = issue.or(mr.map(|m| (m, "merge_requests", "ref-mr"))) else { continue };
            let link = format!(
                r#"<a href="{}/-/{path}/{iid}" class="gfm-ref {class} {state}" title="{}">{}{iid}</a>"#,
                t.project_url,
                escape_html(title),
                kind.as_str()
            );
            (kind.start(), n.end(), link)
        };
        out.push_str(&text[last..start]);
        out.push_str(&link);
        last = end;
    }
    out.push_str(&text[last..]);
    out
}

/// Where an address of the forge the project came from leads here (`services::origin_links`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HereLink {
    pub href: String,
    /// HTML: what a link reads as here when its words are its address.
    pub text: String,
    /// Its class and its title then, as a reference (`#12`) has.
    pub class: Option<String>,
    pub title: Option<String>,
}

/// The other sites' addresses the links of sanitized HTML lead to, each once, in order.
pub fn outside_links(html: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let tags = html.match_indices("<a ").map(|(at, _)| &html[at..]);
    let hrefs = tags.filter_map(|tag| href_of(&tag[..tag.find('>')?]).map(|(from, to)| unescape(&tag[from..to])));
    hrefs.filter(|a| a.starts_with("http://") || a.starts_with("https://")).filter(|a| seen.insert(a.clone())).collect()
}

/// Sanitized HTML whose links to an address of `here` lead to its place instead: one whose words
/// are its address reads as the place, another keeps its own words.
pub fn link_here(html: &str, here: &std::collections::HashMap<String, HereLink>) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find("<a ") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some((tag, after)) = rest.find('>').map(|end| rest.split_at(end + 1)) else { break };
        rest = after;
        let place = href_of(tag).and_then(|(from, to)| Some((from, to, here.get(&unescape(&tag[from..to]))?)));
        let Some((from, to, place)) = place else {
            out.push_str(tag);
            continue;
        };
        let href = escape_html(&place.href);
        match after.split_once("</a>") {
            Some((words, _)) if same_address(words, &tag[from..to]) => {
                let attr =
                    |name: &str, v: &Option<String>| v.as_ref().map(|v| format!(" {name}=\"{}\"", escape_html(v))).unwrap_or_default();
                out.push_str(&format!("<a href=\"{href}\"{}{}>{}", attr("class", &place.class), attr("title", &place.title), place.text));
                rest = &after[words.len()..];
            }
            _ => {
                out.push_str(&tag[..from]);
                out.push_str(&href);
                out.push_str(&tag[to..]);
            }
        }
    }
    out.push_str(rest);
    out
}

/// Sanitized HTML where a paragraph's link alone on its line, its words its address, gives way to
/// what `f` makes of that address (a block: the paragraph ends before it, and goes on after); it
/// stays where `f` gives none. One inside something else (a list's item, bold words) is not asked.
pub fn lone_links(html: &str, mut f: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find("<p>") {
        let Some(len) = rest[at + 3..].find("</p>") else { break };
        out.push_str(&rest[..at]);
        let body = &rest[at + 3..at + 3 + len];
        rest = &rest[at + 3 + len + 4..];
        let mut words: Vec<&str> = Vec::new();
        let (mut blocks, mut open) = (String::new(), 0);
        for line in body.split('\n') {
            let block = if open == 0 { lone_address(line).and_then(|a| f(&a)) } else { None };
            match block {
                Some(block) => {
                    push_paragraph(&mut blocks, &words);
                    words.clear();
                    blocks.push_str(&block);
                }
                None => {
                    open += open_tags(line);
                    words.push(line);
                }
            }
        }
        if blocks.is_empty() {
            out.push_str(&format!("<p>{body}</p>"));
        } else {
            push_paragraph(&mut blocks, &words);
            out.push_str(&blocks);
        }
    }
    out.push_str(rest);
    out
}

fn push_paragraph(out: &mut String, lines: &[&str]) {
    let text = lines.join("\n");
    let mut text = text.trim();
    while let Some(less) = text.strip_suffix("<br>").or_else(|| text.strip_prefix("<br>")) {
        text = less.trim();
    }
    if !text.is_empty() {
        out.push_str(&format!("<p>{text}</p>"));
    }
}

/// The address of a line that is a link and nothing else, its words its address.
fn lone_address(line: &str) -> Option<String> {
    let line = line.trim();
    let line = line.strip_suffix("<br>").unwrap_or(line).trim_end();
    let link = line.strip_prefix("<a ").and(line.strip_suffix("</a>"))?;
    let (tag, words) = link.split_at(link.find('>')? + 1);
    let (from, to) = href_of(tag)?;
    (!words.contains('<') && same_address(words, &tag[from..to])).then(|| unescape(&tag[from..to]))
}

/// How many more elements are open after `line` than before it.
fn open_tags(line: &str) -> i32 {
    let tags = line.match_indices('<').map(|(at, _)| &line[at + 1..]);
    tags.map(|tag| {
        let name = tag.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
        match name {
            _ if tag.starts_with('/') => -1,
            "" | "br" | "img" | "input" | "source" | "wbr" => 0,
            _ => 1,
        }
    })
    .sum()
}

/// Where the `href` of an `<a …>` is in its tag: ammonia writes every value in double quotes, and
/// escapes those it holds.
fn href_of(tag: &str) -> Option<(usize, usize)> {
    let mut at = tag.find(' ')?;
    loop {
        let from = at + tag[at..].find("=\"")? + 2;
        let to = from + tag[from..].find('"')?;
        if tag[at..from - 2].trim_start() == "href" {
            return Some((from, to));
        }
        at = to + 1;
    }
}

/// The text ammonia wrote as `s`.
fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&nbsp;", "\u{a0}").replace("&amp;", "&")
}

/// Whether a link's words are its address: as written (`www.` ones too), or percent-encoded.
fn same_address(words: &str, href: &str) -> bool {
    let decoded = |s: &str| percent_encoding::percent_decode_str(&unescape(s)).decode_utf8_lossy().into_owned();
    let (words, href) = (decoded(words), decoded(href));
    !words.is_empty() && (words == href || href.strip_prefix("http://") == Some(&words))
}

#[derive(Clone)]
struct LinkRewriter {
    base_dir: String,
    project_url: String,
    git_ref: String,
}

impl<'a> ammonia::UrlRelativeEvaluate<'a> for LinkRewriter {
    fn evaluate<'u>(&self, url: &'u str) -> Option<std::borrow::Cow<'u, str>> {
        // instance URLs (`/-/project/<id>/uploads/...`) stay as they are
        if url.starts_with('#') || url.starts_with("//") || url.starts_with("/-/") {
            return Some(url.into());
        }
        // GitLab's project uploads (imported text, glab): served under the project
        if let Some(rest) = url.strip_prefix("/uploads/") {
            return Some(format!("{}/-/uploads/{rest}", self.project_url).into());
        }
        let (path, anchor) = match url.split_once('#') {
            Some((p, a)) => (p, format!("#{a}")),
            None => (url, String::new()),
        };
        let resolved = normalize(&format!("{}{}", self.base_dir, path.trim_start_matches("./")), url.starts_with('/'));
        let kind = if is_image(path) { "raw" } else { "blob" };
        Some(format!("{}/-/{kind}/{}/{resolved}{anchor}", self.project_url, self.git_ref).into())
    }
}

fn normalize(path: &str, absolute: bool) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let path = if absolute { path.rsplit_once("//").map(|(_, p)| p).unwrap_or(path).trim_start_matches('/') } else { path };
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_rust_per_line() {
        let h = Highlighter::new();
        let lines = h.highlight_lines("src/main.rs", "fn main() {\n    let s = \"a\nb\";\n}\n");
        assert_eq!(lines.len(), 4);
        assert!(lines[0].contains("hl-"));
        // a string spanning lines is closed and reopened
        assert_eq!(lines[1].matches("<span").count(), lines[1].matches("</span>").count());
        assert_eq!(lines[2].matches("<span").count(), lines[2].matches("</span>").count());
        assert_eq!(h.language("x.rs", ""), "Rust");
    }

    #[test]
    fn some_lines_of_a_file_read_as_in_the_whole() {
        let h = Highlighter::new();
        let code = "/* a\n b */\nfn main() {\n    let s = \"x\";\n}\n\n";
        let whole = h.highlight_lines("a.rs", code);
        assert_eq!(h.highlight_range("a.rs", code, 2, 3), whole[1..4], "a comment begun before them");
        let end = h.highlight_range("a.rs", code, 5, 2);
        assert_eq!(end.iter().map(|l| strip_tags(l)).collect::<Vec<_>>(), ["}", ""], "an empty last line is a line");
        assert_eq!(h.highlight_range("a.unknownext", "<a>\n<b>\n", 2, 1), ["&lt;b&gt;"]);
    }

    #[test]
    fn links_alone_on_their_line() {
        let a = "https://x.example/a#L1";
        let shown = |md: &str| lone_links(&markdown(md, "/g/p", "main", ""), |to| (to == a).then(|| "<div>code</div>".into()));
        assert_eq!(shown(a).trim(), "<div>code</div>");
        assert_eq!(shown(&format!("See\n{a}\nthere")).trim(), "<p>See</p><div>code</div><p>there</p>");
        assert_eq!(shown(&format!("See  \n{a}  \nthere")).trim(), "<p>See</p><div>code</div><p>there</p>", "hard breaks");
        assert_eq!(shown(&format!("> {a}")).matches("<div>").count(), 1, "quoted");
        for md in [
            format!("See {a}"),
            format!("[words]({a})"),
            format!("- {a}"),
            format!("`{a}`"),
            format!("```\n{a}\n```"),
            format!("**bold\n{a}\nbold**"),
            "https://x.example/b#L1".to_string(),
        ] {
            assert_eq!(shown(&md), markdown(&md, "/g/p", "main", ""), "{md}");
        }
    }

    #[test]
    fn highlights_toml() {
        let h = Highlighter::new();
        for path in ["Cargo.toml", "app/pyproject.toml", "Cargo.lock"] {
            assert_eq!(h.language(path, ""), "TOML", "{path}");
        }
        let lines = h.highlight_lines("Cargo.toml", "[package]\nname = \"x\" # the name\nlist = [\n  1,\n]\n");
        assert_eq!(lines.len(), 5);
        assert!(lines[0].contains("hl-entity hl-name hl-tag hl-table"), "{}", lines[0]);
        assert!(
            lines[1].contains("hl-attribute-name") && lines[1].contains("hl-string") && lines[1].contains("hl-comment"),
            "{}",
            lines[1]
        );
        assert!(lines[3].contains("hl-constant hl-numeric"), "{}", lines[3]);
        // and in Markdown's fenced blocks
        assert!(h.highlight_block("toml", "a = true\n").is_some_and(|b| b.contains("hl-boolean")));
    }

    #[test]
    fn languages_by_extension() {
        let h = Highlighter::new();
        for (path, language) in [
            ("a.js", "JavaScript"),
            ("a.mjs", "JavaScript"),
            ("a.cjs", "JavaScript"),
            ("a.jsx", "JSX"),
            ("a.ts", "TypeScript"),
            ("a.tsx", "TSX"),
            ("a.yml", "YAML"),
            ("a.xsd", "XML"),
            ("a.tpl", "HTML"),
            ("a.fish", "Bash"),
            ("a.r", "R"),
            ("Makefile", "Makefile"),
        ] {
            assert_eq!(h.language(path, ""), language, "{path}");
        }
        for lang in ["ts", "tsx", "typescript", "js", "javascript", "mjs", "cjs", "jsx", "yml", "sh", "zsh", "fish", "py", "rs", "golang"] {
            assert!(h.highlight_block(lang, "x = 1\n").is_some_and(|b| b.contains("hl-")), "{lang}");
        }
    }

    #[test]
    fn a_line_that_changes_the_ones_before_it_keeps_the_colors() {
        let h = Highlighter::new();
        let code = "const a = b ? (\n  c\n) : (\n  <Trans\n    t={t}\n  />\n);\n";
        let lines = h.highlight_lines("a.tsx", code);
        assert_eq!(lines.iter().map(|l| strip_tags(l)).collect::<Vec<_>>(), code.lines().map(escape_html).collect::<Vec<_>>());
        assert!(lines[0].contains("hl-keyword") && lines[3].contains("hl-tag") && lines[4].contains("hl-attribute-name"), "{lines:#?}");
    }

    /// syntect 5.3.0 never finished this one's last line. In a process of its own: a thread that loops
    /// can't be stopped, and this one takes ever more memory.
    #[test]
    fn a_line_that_looped_ends() {
        const CHILD: &str = "FORGUST_TEST_HIGHLIGHT";
        const CODE: &str = r#"seAct(() => {
ate(() => {
  map((id) => {
urn [rawn.map((e) => {
     rn line(
  useEffect(() => {ne(() => {
function LView({ i={{ tr: `tranx, ${return (
function Details({ ct= "part" ? history?.since?.get(linkKey({urn (
 ul     {mt d = by (
   seMemo(ilter((wners.some((o) => o.toLowerC
"#;
        if std::env::var_os(CHILD).is_some() {
            let h = Highlighter::new();
            for path in ["a.js", "a.ts", "a.tsx"] {
                assert_eq!(h.highlight_lines(path, CODE).len(), CODE.lines().count(), "{path}");
            }
            return;
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "render::tests::a_line_that_looped_ends"])
            .env(CHILD, "1")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if start.elapsed() > std::time::Duration::from_secs(20) {
                child.kill().unwrap();
                child.wait().unwrap();
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert!(status.expect("still highlighting after 20 s").success());
    }

    #[test]
    fn only_markdown_emphasis_is_in_italics() {
        // in the light theme as in the dark one: comments are upright in both
        let h = Highlighter::new();
        let italics: Vec<&str> = h.css().split_inclusive('}').filter(|rule| rule.contains("italic;")).collect();
        for theme in ["data-theme=light]", "data-theme=dark]"] {
            assert!(italics.iter().any(|rule| rule.contains(theme)), "{theme}: emphasis lost its italics");
        }
        assert!(italics.iter().all(|rule| rule.contains(".hl-markup.hl-italic")), "{italics:?}");
    }

    #[test]
    fn upload_links() {
        let h = markdown("![a](/-/project/3/uploads/abc/a.png) [b](/uploads/def/b.zip)", "/g/p", "main", "");
        assert!(h.contains(r#"src="/-/project/3/uploads/abc/a.png""#), "{h}");
        assert!(h.contains(r#"href="/g/p/-/uploads/def/b.zip""#), "{h}");
    }

    #[test]
    fn non_ascii_after_a_tag_does_not_panic() {
        // a text run starting with a multi-byte char right after a tag
        assert_eq!(
            split_html_lines("<span class=\"c\">é\nÉlément</span>\n"),
            vec!["<span class=\"c\">é</span>".to_string(), "<span class=\"c\">Élément</span>".to_string()]
        );
        let h = Highlighter::new();
        let lines = h.highlight_lines("src/lib.rs", "/*\né\n*/\n");
        assert_eq!(lines.len(), 3);
        assert!(lines[1].contains('é'));
    }

    #[test]
    fn plain_text_is_escaped() {
        let h = Highlighter::new();
        assert_eq!(h.highlight_lines("notes.unknownext", "<b>\n"), vec!["&lt;b&gt;".to_string()]);
    }

    #[test]
    fn finds_references_but_not_emails_entities_or_paths() {
        let r = find_refs("Hi @Alice and @bob.smith, see #12, !3 and #12 again. a@b.com &#39; x#4 path/#9 @a");
        assert_eq!(r.users, vec!["alice", "bob.smith", "a"]);
        assert_eq!(r.issues, vec![12]);
        assert_eq!(r.mrs, vec![3]);
    }

    #[test]
    fn code_keeps_its_language_class_only() {
        let out = markdown("```suggestion:-0+1\nx\n```\n\n<code class=\"evil\">y</code>", "/p", "main", "");
        assert!(out.contains(r#"<code class="language-suggestion:-0+1">"#), "{out}");
        assert!(!out.contains("evil"), "{out}");
    }

    #[test]
    fn prose_references_skip_code() {
        let r = refs_in_prose("cc @rita, `@olivia` and\n\n```\n@dave #4\n```\n\nfixes #1");
        assert_eq!(r.users, vec!["rita"]);
        assert_eq!(r.issues, vec![1]);
    }

    #[test]
    fn links_known_references_outside_code_and_links() {
        let mut t = RefTargets { project_url: "/acme/api".into(), ..Default::default() };
        t.users.insert("alice".into(), "Alice <A>".into());
        t.issues.insert(12, ("Crash".into(), "closed".into()));
        t.mrs.insert(3, ("Fix".into(), "opened".into()));
        let html = markdown("@alice fixed #12 in !3; `#12` and [#12](x) stay; #99 and @nobody too. It&#39;s fine", "/acme/api", "main", "");
        let out = link_refs(&html, &t);
        assert!(out.contains(r#"<a href="/alice" class="gfm-ref user-mention" title="Alice &lt;A&gt;">@alice</a>"#), "{out}");
        assert!(out.contains(r#"<a href="/acme/api/-/issues/12" class="gfm-ref ref-issue closed" title="Crash">#12</a> in"#), "{out}");
        assert!(out.contains(r#"<a href="/acme/api/-/merge_requests/3" class="gfm-ref ref-mr opened" title="Fix">!3</a>"#), "{out}");
        assert!(out.contains("<code>#12</code>"), "{out}");
        assert_eq!(out.matches("/-/issues/12").count(), 1, "{out}");
        assert!(out.contains("#99 and @nobody"), "{out}");
    }

    #[test]
    fn a_number_shared_with_merge_requests() {
        let mut t = RefTargets { project_url: "/acme/api".into(), ..Default::default() };
        t.issues.insert(12, ("Crash".into(), "opened".into()));
        t.numbered.insert(45, ("Fix".into(), "merged".into()));
        t.numbered.insert(12, ("Never: the issue is #12".into(), "merged".into()));
        let out = link_refs("<p>#45 for #12, not !45</p>", &t);
        assert_eq!(
            out,
            r#"<p><a href="/acme/api/-/merge_requests/45" class="gfm-ref ref-mr merged" title="Fix">#45</a> for <a href="/acme/api/-/issues/12" class="gfm-ref ref-issue opened" title="Crash">#12</a>, not !45</p>"#
        );
    }

    #[test]
    fn links_lead_here() {
        let md = "See https://github.com/acme/shop/issues/12?a=1&b=\"2, www.github.com/acme/shop/wiki,\n[the *fix*](https://github.com/acme/shop/pull/45 \"href=\") and https://github.com/acme/shop/blob/main/é.md.\n\n`https://github.com/acme/shop/issues/12`";
        let html = markdown(md, "/x/shop", "main", "");
        let to = outside_links(&html);
        assert_eq!(
            to,
            [
                "https://github.com/acme/shop/issues/12?a=1&b=%222",
                "http://www.github.com/acme/shop/wiki",
                "https://github.com/acme/shop/pull/45",
                "https://github.com/acme/shop/blob/main/%C3%A9.md",
            ],
            "{html}"
        );
        let place = |href: &str, text: &str| HereLink { href: href.into(), text: text.into(), class: None, title: None };
        let here = std::collections::HashMap::from([
            (
                to[0].clone(),
                HereLink {
                    class: Some("gfm-ref ref-issue closed".into()),
                    title: Some("A \"<b>\"".into()),
                    ..place("/x/shop/-/issues/12", "#12")
                },
            ),
            (to[1].clone(), place("/x/shop/-/wiki", "wiki")),
            (to[2].clone(), place("/x/shop/-/merge_requests/45", "!45")),
            (to[3].clone(), place("/x/shop/-/blob/main/%C3%A9.md", "<code>é.md</code>")),
        ]);
        let out = link_here(&html, &here);
        assert!(
            out.starts_with(
                r#"<p>See <a href="/x/shop/-/issues/12" class="gfm-ref ref-issue closed" title="A &quot;&lt;b&gt;&quot;">#12</a>, "#
            ),
            "{out}"
        );
        assert!(out.contains(r#"<a href="/x/shop/-/wiki">wiki</a>"#), "{out}");
        assert!(
            out.contains(r#"<a href="/x/shop/-/merge_requests/45" title="href=" rel="noopener noreferrer">the <em>fix</em></a>"#),
            "its own words and title stay: {out}"
        );
        assert!(out.contains(r#"<a href="/x/shop/-/blob/main/%C3%A9.md"><code>é.md</code></a>."#), "{out}");
        assert!(out.contains("<code>https://github.com/acme/shop/issues/12</code>"), "code is left alone: {out}");
        assert_eq!(link_here(&html, &Default::default()), html);
    }

    #[test]
    fn markdown_is_sanitized_and_links_rewritten() {
        let html = markdown(
            "# Title\n<script>alert(1)</script>\n[doc](docs/a.md) ![img](./img/x.png) [ext](https://example.com)",
            "/acme/api",
            "main",
            "",
        );
        assert!(!html.contains("<script"));
        assert!(html.contains("/acme/api/-/blob/main/docs/a.md"));
        assert!(html.contains("/acme/api/-/raw/main/img/x.png"));
        assert!(html.contains("https://example.com"));
    }

    #[test]
    fn alerts_and_math_are_marked_for_the_browser() {
        let html = markdown(
            "> [!WARNING]\n> Mind the gap.\n\nInline $x^2$ and prices $5 and $10.\n\n```math\na+b\n```\n\n<div class=\"markdown-alert evil\" data-math-style=\"x\">no</div>",
            "/acme/api",
            "main",
            "",
        );
        assert!(html.contains(r#"<div class="markdown-alert markdown-alert-warning">"#), "{html}");
        assert!(html.contains(r#"<p class="markdown-alert-title">Warning</p>"#), "{html}");
        assert!(html.contains(r#"<span data-math-style="inline">x^2</span>"#), "{html}");
        assert!(html.contains("prices $5 and $10"), "dollars in prose stay: {html}");
        assert!(html.contains(r#"<code class="language-math" data-math-style="display">a+b"#), "{html}");
        assert!(!html.contains("evil") && !html.contains(r#"data-math-style="x""#), "{html}");
        // a `$` glued to a word closes no math: the text keeps its own Markdown
        let html = markdown(
            "At **http://$HOST:8080**, and\n**http://$HOST:8027**. Then $a$ and `$` $b$, \\$c and > $x$y $z$.",
            "/acme/api",
            "main",
            "",
        );
        assert!(html.contains("At <strong>http://$HOST:8080</strong>, and\n<strong>http://$HOST:8027</strong>."), "{html}");
        assert!(
            html.contains(r#"Then <span data-math-style="inline">a</span> and <code>$</code> <span data-math-style="inline">b</span>"#),
            "{html}"
        );
        assert!(html.contains(r#"$c and &gt; $x$y <span data-math-style="inline">z</span>."#), "{html}");
        // inside a quote and a list too, and with a multibyte text before
        let html = markdown("> - é **http://$A** and **http://$B**", "/acme/api", "main", "");
        assert!(html.contains("é <strong>http://$A</strong> and <strong>http://$B</strong>"), "{html}");
    }

    #[test]
    fn a_readme_keeps_the_html_github_keeps() {
        let html = markdown(
            "<p align=\"center\">\n  <picture>\n    <source media=\"(prefers-color-scheme: dark)\" srcset=\"img/dark.png, img/dark@2x.png 2x\" />\n    <img src=\"img/light.png\" alt=\"Logo\" width=\"300\" />\n  </picture>\n</p>\n\n<details><summary>More</summary>\n\nHidden **text**\n\n</details>\n\nPress <kbd>Ctrl</kbd>+<kbd>C</kbd>. H<sub>2</sub>O, x<sup>2</sup><br>\n<img src=\"img/a.png#gh-dark-mode-only\"><img src=\"img/b.png#gh-light-mode-only\">\n\n<table><tr><td align=\"center\">Cell</td></tr></table>\n\n<a name=\"install\"></a>\n\n## Install",
            "/acme/api",
            "main",
            "docs",
        );
        assert!(html.contains(r#"<p align="center">"#), "{html}");
        assert!(
            html.contains(r#"<source media="(prefers-color-scheme: dark)" srcset="/acme/api/-/raw/main/docs/img/dark.png, /acme/api/-/raw/main/docs/img/dark@2x.png 2x">"#),
            "{html}"
        );
        assert!(html.contains(r#"<img src="/acme/api/-/raw/main/docs/img/light.png" alt="Logo" width="300">"#), "{html}");
        assert!(html.contains("<details><summary>More</summary>") && html.contains("Hidden <strong>text</strong>"), "{html}");
        assert!(html.contains("<kbd>Ctrl</kbd>+<kbd>C</kbd>. H<sub>2</sub>O, x<sup>2</sup><br>"), "{html}");
        // the theme an image is for stays at the end of its address
        assert!(html.contains(r#"src="/acme/api/-/raw/main/docs/img/a.png#gh-dark-mode-only""#), "{html}");
        assert!(html.contains(r#"<td align="center">Cell</td>"#), "{html}");
        // an anchor and a heading's id are the text's own, as on GitHub
        assert!(html.contains(r#"<a name="user-content-install" rel="noopener noreferrer"></a>"#), "{html}");
        assert!(
            html.contains(r##"<h2 id="user-content-install">Install<a href="#install" aria-label="Link to heading 'Install'" class="anchor" rel="noopener noreferrer"></a></h2>"##),
            "{html}"
        );
    }

    #[test]
    fn a_picture_source_for_another_media_never_applies() {
        let html = markdown(
            "<picture><source media=\"(min-width: 800px)\" srcset=\"wide.png\"><img src=\"narrow.png\"></picture>",
            "/acme/api",
            "main",
            "",
        );
        // without its media it would always win over the `<img>`
        assert!(html.contains(r#"<source media="not all" srcset="/acme/api/-/raw/main/wide.png">"#), "{html}");
    }

    #[test]
    fn a_srcset_address_keeps_its_commas() {
        let html = markdown(
            "<picture><source srcset=\"https://img.example/badge/a,b.svg 1x, img/c.png 2x,img/d.png\"><img src=\"x.png\"></picture>",
            "/acme/api",
            "main",
            "",
        );
        assert!(
            html.contains(
                r#"srcset="https://img.example/badge/a,b.svg 1x, /acme/api/-/raw/main/img/c.png 2x, /acme/api/-/raw/main/img/d.png""#
            ),
            "{html}"
        );
    }

    #[test]
    fn a_readme_html_cannot_reach_the_page() {
        let html = markdown(
            "<script>alert(1)</script><style>body{display:none}</style>\n\n<img src=\"x.png\" onerror=\"alert(2)\"><iframe src=\"https://evil.example\"></iframe>\n<picture><source srcset=\"javascript:alert(3)\" media=\"print\" type=\"text/html\"><source srcset=\"data:image/png;base64,AAAA 2x\"></picture>\n<div id=\"root\" class=\"modal\" align=\"evil\" style=\"position:fixed\">a</div>\n<span class=\"btn hl-keyword\">b</span> <a class=\"btn\" href=\"javascript:alert(4)\">c</a>\n<input type=\"text\" value=\"password\"> <form action=\"/x\"><button>Send</button></form>",
            "/acme/api",
            "main",
            "",
        );
        for bad in [
            "<script",
            "alert(1)",
            "<style",
            "display:none",
            "onerror",
            "<iframe",
            "javascript:",
            "data:",
            "print",
            "text/html",
            "modal",
            "evil",
            "style=",
            "btn",
            "<form",
            "action=",
        ] {
            assert!(!html.contains(bad), "{bad} in {html}");
        }
        // an id never clashes with the page's
        assert!(html.contains(r#"<div id="user-content-root">a</div>"#), "{html}");
        // a box to tick, never a field to type in
        assert!(html.contains(r#"<input type="checkbox" disabled="">"#), "{html}");
    }

    #[test]
    fn fenced_code_is_highlighted_as_files_are() {
        let h = Highlighter::new();
        let extras = MarkdownExtras { images: None, code: Some(&h) };
        let html = markdown_with(
            "```rust\nfn main() { let s = \"<b>\"; }\n```\n\n```sh\npip install shop\n```\n\n```\nplain <i>\n```\n\n```nonsense\nx < y\n```\n\n```mermaid\ngraph TD; A-->B\n```\n\n```math\na+b\n```\n\n```suggestion:-0+1\nx\n```",
            "/acme/api",
            "main",
            "",
            extras,
        );
        let rust = html.split("<code class=\"language-rust\">").nth(1).expect(&html);
        assert!(rust.starts_with("<span class=\"hl-source hl-rust\">"), "{html}");
        assert!(rust.contains("hl-keyword") && rust.contains("&lt;b&gt;") && !rust.contains("<b>"), "{html}");
        assert!(html.contains("<code class=\"language-sh\"><span class=\"hl-source hl-shell"), "{html}");
        // what it cannot colour stays as written
        assert!(html.contains("<pre><code>plain &lt;i&gt;\n</code></pre>"), "{html}");
        assert!(html.contains("<code class=\"language-nonsense\">x &lt; y\n</code>"), "{html}");
        assert!(html.contains("<code class=\"language-mermaid\">graph TD; A--&gt;B\n</code>"), "{html}");
        assert!(html.contains(r#"<code class="language-math" data-math-style="display">a+b"#), "{html}");
        assert!(html.contains("<code class=\"language-suggestion:-0+1\">x\n</code>"), "{html}");
    }

    #[test]
    fn images_of_other_sites_keep_their_theme_through_the_proxy() {
        let secrets = crate::crypto::SecretBox::from_base64(&crate::crypto::SecretBox::generate_key()).unwrap();
        let px = ImageProxy::new(secrets, "https://forge.example");
        let extras = MarkdownExtras { images: Some(&px), code: None };
        let html = markdown_with(
            "![a](https://img.example/a.png#gh-dark-mode-only)\n<picture><source media=\"(prefers-color-scheme:dark)\" srcset=\"https://img.example/d.png 2x\"><img src=\"https://forge.example/x.png\"></picture>",
            "/acme/api",
            "main",
            "",
            extras,
        );
        let a = px.path("https://img.example/a.png");
        assert!(html.contains(&format!(r#"src="{a}#gh-dark-mode-only""#)), "{html}");
        let d = px.path("https://img.example/d.png");
        assert!(html.contains(&format!(r#"<source media="(prefers-color-scheme: dark)" srcset="{d} 2x">"#)), "{html}");
        // this instance's own images are not proxied
        assert!(html.contains(r#"<img src="https://forge.example/x.png">"#), "{html}");
    }

    #[test]
    fn emoji_shortcodes_are_emoji() {
        let html = markdown("Works :tada: :+1:, not `:tada:` in code, nor :not-an-emoji: or 10:30:45.", "/acme/api", "main", "");
        assert!(html.contains("Works 🎉 👍,"), "{html}");
        assert!(html.contains("<code>:tada:</code>"), "code stays as written: {html}");
        assert!(html.contains(":not-an-emoji:") && html.contains("10:30:45"), "{html}");
    }
}

#[cfg(test)]
mod css_tests {
    #[test]
    fn every_selector_is_scoped() {
        let css = super::Highlighter::new().css().to_string();
        assert!(css.contains(":root[data-theme=dark] .hl-"));
        assert!(css.contains(":root:not([data-theme=light]) .hl-"));
        assert!(css.contains(":root[data-theme=light] .hl-"));
        // no rule of one theme may apply in the other: every selector carries its scope
        let body: String =
            css.lines().filter(|l| !l.starts_with("/*") && !l.starts_with("@media") && l.trim() != "}").collect::<Vec<_>>().join("\n");
        for rule in body.split('}') {
            let Some((selectors, _)) = rule.split_once('{') else { continue };
            for sel in selectors.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                assert!(sel.starts_with(":root"), "unscoped selector: {sel}");
            }
        }
    }

    /// The code can be read wherever it shows, and the editor's colors are the same ones.
    #[test]
    fn every_color_is_legible_on_what_is_behind_it() {
        use super::{Color, DARK, LIGHT, contrast, rgb};
        let styles = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/src/styles.css")).unwrap();
        let hex = |v: &str| u32::from_str_radix(v.trim().trim_end_matches(';'), 16).ok().map(rgb);
        // what is behind the code is what the site has: light first, then dark, by the system and chosen
        let token = |name: &str| styles.lines().filter_map(|l| hex(l.trim().strip_prefix(&format!("{name}: #"))?)).collect::<Vec<_>>();
        for (names, light, dark) in
            [(["--bg", "--bg-subtle"], LIGHT.page, DARK.page), (["--add-bg", "--del-bg"], LIGHT.tinted, DARK.tinted)]
        {
            for (i, name) in names.into_iter().enumerate() {
                assert_eq!(token(name), [light[i], dark[i], dark[i]], "{name}");
            }
        }
        let css = super::Highlighter::new().css().to_string();
        let (page, tinted) = css.rsplit_once(":root .diff-line.add,").unwrap();
        let colors = |css: &str, scheme: &str| -> Vec<Color> {
            css.lines().filter_map(|l| hex(l.trim().strip_prefix(&format!("--hl-{scheme}-"))?.split_once(": #")?.1)).collect()
        };
        for scheme in [&LIGHT, &DARK] {
            for (css, behind) in [(page, scheme.page), (tinted, scheme.tinted)] {
                let colors = colors(css, scheme.name);
                assert!(colors.len() > 10, "{}: {}", scheme.name, colors.len());
                for c in colors {
                    assert!(behind.iter().all(|b| contrast(c, *b) >= 4.5), "{}: {c:?} on {behind:?}", scheme.name);
                }
            }
        }
        let editor: Vec<(&str, &str)> = styles
            .split(".code-editor .tok-")
            .skip(1)
            .filter_map(|rule| rule.split_once("light-dark(#")?.1.split_once(')')?.0.split_once(", #"))
            .collect();
        assert_eq!(editor.len(), 9, "{editor:?}");
        for (light, dark) in editor {
            assert!(colors(page, "light").contains(&hex(light).unwrap()), "#{light} is none of the light theme's");
            assert!(colors(page, "dark").contains(&hex(dark).unwrap()), "#{dark} is none of the dark theme's");
        }
    }

    #[test]
    fn scope_css_handles_lists_and_comments() {
        let css = "/* c */\n.a, .b .c {\n color: red;\n}\n.d { color: blue; }";
        let out = super::scope_css(css, ":root[x]");
        assert!(out.contains(":root[x] .a,\n:root[x] .b .c {"), "{out}");
        assert!(out.contains(":root[x] .d {"), "{out}");
        assert!(!out.contains("/*"));
    }
}
