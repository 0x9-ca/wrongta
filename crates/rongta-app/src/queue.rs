//! This module manages the Windows settings in the queue's print ticket.
//!
//! The 9 document settings of [`rongta_settings::queue_defs`] live in the
//! queue's print ticket and nowhere else. This module reads them from the
//! queue's PrintCapabilities and print ticket and writes a changed ticket
//! back as the queue's devmode, for the current user (`SetPrinter` level 9)
//! or as the default for every user (level 8, needs
//! `PRINTER_ACCESS_ADMINISTER`).
//!
//! The portable part parses the Print Schema XML Windows returns (a small,
//! strict parser with size and depth limits: no DTD, no external
//! entities) and builds the delta ticket. The Windows part calls
//! prntvpt.dll, which is loaded from System32 at run time.
//!
//! Windows stores the cash drawer and panel button settings as printer
//! properties outside the print ticket, so `printer_props` handles reads
//! and writes for both settings.

#[cfg(any(windows, test))]
use std::io;
use std::rc::Rc;

use rongta_settings::{queue_defs, QueueStore, SettingDef};

/// Print Schema framework namespace.
pub const PSF: &str = "http://schemas.microsoft.com/windows/2003/08/printing/printschemaframework";
/// Print Schema keywords namespace (standard features such as
/// psk:PageMediaSize).
pub const PSK: &str = "http://schemas.microsoft.com/windows/2003/08/printing/printschemakeywords";

/// Largest Print Schema document accepted (the RP332 queues return about
/// 30 KB of PrintCapabilities).
pub const MAX_XML_BYTES: usize = 4 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_ELEMENTS: usize = 200_000;
/// Attributes of one element, and namespace declarations in scope. Both are
/// searched one by one, and the documents of a queue have a handful.
const MAX_ATTRIBUTES: usize = 256;
const MAX_NAMESPACE_LEN: usize = 1024;
const MAX_OPTIONS: usize = 1024;
const MAX_NAME_LEN: usize = 128;
const MAX_LABEL_CHARS: usize = 256;

// ---------------------------------------------------------------------------
// Minimal XML reader
// ---------------------------------------------------------------------------

/// One element, with namespaces resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Element {
    ns: Rc<str>,
    local: String,
    /// The `name` attribute of a Print Schema framework element, resolved
    /// as a QName (namespace, local part). Elsewhere it can be any text.
    name: Option<(Rc<str>, String)>,
    children: Vec<Element>,
    text: String,
}

impl Element {
    fn is(&self, ns: &str, local: &str) -> bool {
        &*self.ns == ns && self.local == local
    }

    fn children_named<'a>(&'a self, ns: &'a str, local: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |c| c.is(ns, local))
    }
}

struct Parser<'a> {
    s: &'a str,
    pos: usize,
    scopes: Vec<Vec<(String, Rc<str>)>>,
    elements: usize,
}

fn err(msg: impl Into<String>) -> String {
    format!("print schema XML: {}", msg.into())
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.s[self.pos..]
    }

    fn skip_past(&mut self, end: &str) -> Result<&'a str, String> {
        let rest = self.rest();
        let at = rest.find(end).ok_or_else(|| err(format!("missing {end}")))?;
        self.pos += at + end.len();
        Ok(&rest[..at])
    }

    fn skip_ws(&mut self) {
        let rest = self.rest();
        let trimmed = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        self.pos += rest.len() - trimmed.len();
    }

    fn read_name(&mut self) -> Result<&'a str, String> {
        let rest = self.rest();
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '>' | '='))
            .unwrap_or(rest.len());
        let name = &rest[..end];
        if name.is_empty() || name.len() > MAX_NAME_LEN {
            return Err(err("bad name"));
        }
        self.pos += end;
        Ok(name)
    }

    fn resolve(&self, prefix: &str) -> Result<Rc<str>, String> {
        if prefix == "xml" {
            return Ok("http://www.w3.org/XML/1998/namespace".into());
        }
        for scope in self.scopes.iter().rev() {
            if let Some((_, uri)) = scope.iter().rev().find(|(p, _)| p == prefix) {
                return Ok(uri.clone());
            }
        }
        if prefix.is_empty() {
            Ok("".into())
        } else {
            Err(err(format!("undeclared prefix {prefix}")))
        }
    }

    fn qname(&self, raw: &str) -> Result<(Rc<str>, String), String> {
        let (prefix, local) = raw.split_once(':').unwrap_or(("", raw));
        if local.is_empty() || local.contains(':') {
            return Err(err(format!("bad QName {raw}")));
        }
        Ok((self.resolve(prefix)?, local.to_string()))
    }

    /// Parse the document element (after the prolog).
    fn document(&mut self) -> Result<Element, String> {
        let mut root = None;
        loop {
            self.skip_ws();
            if self.rest().is_empty() {
                break;
            }
            if self.rest().starts_with("<?") {
                self.skip_past("?>")?;
            } else if self.rest().starts_with("<!--") {
                self.skip_past("-->")?;
            } else if self.rest().starts_with("<!") {
                return Err(err("DTDs are not accepted"));
            } else if self.rest().starts_with('<') && root.is_none() {
                root = Some(self.element(0)?);
            } else {
                return Err(err("content outside the document element"));
            }
        }
        root.ok_or_else(|| err("no document element"))
    }

    fn element(&mut self, depth: usize) -> Result<Element, String> {
        if depth > MAX_DEPTH {
            return Err(err("nested too deeply"));
        }
        self.elements += 1;
        if self.elements > MAX_ELEMENTS {
            return Err(err("too many elements"));
        }
        self.pos += 1; // '<'
        let raw_name = self.read_name()?;
        let mut attrs: Vec<(&'a str, String)> = Vec::new();
        let empty = loop {
            self.skip_ws();
            let rest = self.rest();
            if rest.starts_with("/>") {
                self.pos += 2;
                break true;
            }
            if rest.starts_with('>') {
                self.pos += 1;
                break false;
            }
            if attrs.len() >= MAX_ATTRIBUTES {
                return Err(err("too many attributes"));
            }
            let attr = self.read_name()?;
            self.skip_ws();
            if !self.rest().starts_with('=') {
                return Err(err(format!("attribute {attr} without a value")));
            }
            self.pos += 1;
            self.skip_ws();
            let quote = self.rest().chars().next().ok_or_else(|| err("truncated"))?;
            if quote != '"' && quote != '\'' {
                return Err(err("unquoted attribute"));
            }
            self.pos += 1;
            let value = self.skip_past(if quote == '"' { "\"" } else { "'" })?;
            if value.contains('<') {
                return Err(err("< in an attribute value"));
            }
            if attrs.iter().any(|(a, _)| *a == attr) {
                return Err(err(format!("duplicate attribute {attr}")));
            }
            attrs.push((attr, unescape(value)?));
        };
        // Namespace declarations of this element.
        let mut decls: Vec<(String, Rc<str>)> = Vec::new();
        for (attr, value) in &attrs {
            let prefix = if *attr == "xmlns" {
                ""
            } else if let Some(prefix) = attr.strip_prefix("xmlns:") {
                if prefix.is_empty() || value.is_empty() {
                    return Err(err("bad namespace declaration"));
                }
                prefix
            } else {
                continue;
            };
            if value.len() > MAX_NAMESPACE_LEN {
                return Err(err("namespace name too long"));
            }
            decls.push((prefix.to_string(), value.as_str().into()));
        }
        let in_scope: usize = self.scopes.iter().map(Vec::len).sum();
        if in_scope + decls.len() > MAX_ATTRIBUTES {
            return Err(err("too many namespace declarations"));
        }
        self.scopes.push(decls);
        let result = self.element_body(raw_name, &attrs, empty, depth);
        self.scopes.pop();
        result
    }

    fn element_body(
        &mut self,
        raw_name: &str,
        attrs: &[(&str, String)],
        empty: bool,
        depth: usize,
    ) -> Result<Element, String> {
        let (ns, local) = self.qname(raw_name)?;
        let name = match attrs.iter().find(|(a, _)| *a == "name") {
            Some((_, value)) if &*ns == PSF => Some(self.qname(value.trim())?),
            _ => None,
        };
        let mut element = Element {
            ns,
            local,
            name,
            children: Vec::new(),
            text: String::new(),
        };
        if empty {
            return Ok(element);
        }
        loop {
            let rest = self.rest();
            let lt = rest.find('<').ok_or_else(|| err(format!("{raw_name} not closed")))?;
            if lt > 0 {
                element.text.push_str(&unescape(&rest[..lt])?);
                self.pos += lt;
            }
            let rest = self.rest();
            if rest.starts_with("</") {
                self.pos += 2;
                let close = self.read_name()?;
                self.skip_ws();
                if close != raw_name || !self.rest().starts_with('>') {
                    return Err(err(format!("{raw_name} closed by {close}")));
                }
                self.pos += 1;
                return Ok(element);
            } else if rest.starts_with("<!--") {
                self.skip_past("-->")?;
            } else if rest.starts_with("<![CDATA[") {
                self.pos += 9;
                let text = self.skip_past("]]>")?;
                element.text.push_str(text);
            } else if rest.starts_with("<?") {
                self.skip_past("?>")?;
            } else if rest.starts_with("<!") {
                return Err(err("DTDs are not accepted"));
            } else {
                let child = self.element(depth + 1)?;
                element.children.push(child);
            }
        }
    }
}

/// Longest reference between `&` and `;`. Leading zeros are allowed.
const MAX_REFERENCE_LEN: usize = 32;

/// Replace the five predefined entities and character references.
fn unescape(text: &str) -> Result<String, String> {
    if !text.contains('&') {
        return Ok(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let semi = after
            .find(';')
            .filter(|&n| n <= MAX_REFERENCE_LEN)
            .ok_or_else(|| err("bad entity"))?;
        let entity = &after[..semi];
        let c = match entity {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let (digits, radix) = match entity.strip_prefix("#x") {
                    Some(hex) => (hex, 16),
                    None => (entity.strip_prefix('#').unwrap_or_default(), 10),
                };
                // from_str_radix also takes a sign.
                let code = digits
                    .bytes()
                    .all(|b| char::from(b).is_digit(radix))
                    .then(|| u32::from_str_radix(digits, radix).ok())
                    .flatten();
                code.filter(|&c| c != 0)
                    .and_then(char::from_u32)
                    .ok_or_else(|| err(format!("unknown entity &{entity};")))?
            }
        };
        out.push(c);
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn parse(xml: &str) -> Result<Element, String> {
    if xml.len() > MAX_XML_BYTES {
        return Err(err("document too large"));
    }
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    Parser {
        s: xml,
        pos: 0,
        scopes: Vec::new(),
        elements: 0,
    }
    .document()
}

// ---------------------------------------------------------------------------
// Queue features
// ---------------------------------------------------------------------------

/// The queue setting whose ticket feature is `(ns, local)`: a private
/// (non Print Schema) namespace and a local name that is the GPD feature
/// name, alone or after Unidrv's `Job`, `Document` or `Page` scope word.
pub fn ticket_setting(ns: &str, local: &str) -> Option<&'static SettingDef> {
    if ns.is_empty() || ns == PSF || ns == PSK {
        return None;
    }
    queue_defs()
        .filter(|d| d.queue_store() == Some(QueueStore::PrintTicket))
        .find(|d| {
            let Some(feature) = d.queue_feature() else {
                return false;
            };
            ["", "Job", "Document", "Page"]
                .iter()
                .any(|scope| local.strip_prefix(scope) == Some(feature))
        })
}

/// Option and feature names written back into a ticket: ASCII letters,
/// digits and `_` only (Unidrv's GPD names), so a name read from Windows
/// can never change the XML it is written into.
fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Display text read from Windows, without control characters and with a
/// length limit.
fn clean_label(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_LABEL_CHARS)
        .collect()
}

/// The psk:DisplayName property of a feature or option.
fn display_name(element: &Element) -> Option<String> {
    element
        .children_named(PSF, "Property")
        .find(|p| p.name.as_ref().is_some_and(|(ns, l)| &**ns == PSK && l == "DisplayName"))
        .and_then(|p| p.children_named(PSF, "Value").next())
        .map(|v| clean_label(&v.text))
        .filter(|l| !l.is_empty())
}

/// One option of a queue feature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueOption {
    pub ns: String,
    pub name: String,
    pub label: String,
}

/// A queue setting as the queue offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueFeature {
    /// The setting id (`rongta_settings`).
    pub id: &'static str,
    /// Namespace and local name of the ticket feature.
    pub ns: String,
    pub name: String,
    pub label: String,
    pub options: Vec<QueueOption>,
}

impl QueueFeature {
    pub fn option(&self, name: &str) -> Option<&QueueOption> {
        self.options.iter().find(|o| o.name == name)
    }

    /// Label of option `name`, or the name itself.
    pub fn option_label(&self, name: &str) -> String {
        self.option(name)
            .map_or_else(|| name.to_string(), |o| o.label.clone())
    }
}

/// The queue settings among the top-level features of `root` (a
/// psf:PrintCapabilities or psf:PrintTicket element). A feature whose name
/// or option names are not safe is an error, not skipped: it would mean
/// the queue does not carry wrongta's driver.
fn queue_features(root: &Element) -> Result<Vec<(&'static str, &Element)>, String> {
    let mut found: Vec<(&'static str, &Element)> = Vec::new();
    for feature in root.children_named(PSF, "Feature") {
        let Some((ns, local)) = &feature.name else {
            continue;
        };
        let Some(def) = ticket_setting(ns, local) else {
            continue;
        };
        if !is_safe_name(local) {
            return Err(err(format!("unsafe feature name {local}")));
        }
        if found.iter().any(|(id, _)| *id == def.id) {
            return Err(err(format!("{} appears twice", def.id)));
        }
        found.push((def.id, feature));
    }
    Ok(found)
}

/// The queue settings a queue offers, from its PrintCapabilities.
pub fn parse_capabilities(xml: &str) -> Result<Vec<QueueFeature>, String> {
    let root = parse(xml)?;
    if !root.is(PSF, "PrintCapabilities") {
        return Err(err("not a PrintCapabilities document"));
    }
    let mut out = Vec::new();
    for (id, feature) in queue_features(&root)? {
        let (ns, name) = feature.name.clone().unwrap_or_default();
        let mut options = Vec::new();
        for option in feature.children_named(PSF, "Option") {
            let Some((ons, oname)) = &option.name else {
                continue;
            };
            if !is_safe_name(oname) {
                return Err(err(format!("unsafe option name {oname} in {id}")));
            }
            if options.iter().any(|o: &QueueOption| o.name == *oname && *o.ns == **ons) {
                return Err(err(format!("option {oname} of {id} appears twice")));
            }
            if options.len() >= MAX_OPTIONS {
                return Err(err(format!("too many options in {id}")));
            }
            options.push(QueueOption {
                ns: ons.to_string(),
                name: oname.clone(),
                label: display_name(option).unwrap_or_else(|| oname.clone()),
            });
        }
        if options.is_empty() {
            return Err(err(format!("{id} has no options")));
        }
        out.push(QueueFeature {
            id,
            label: display_name(feature).unwrap_or_else(|| name.clone()),
            ns: ns.to_string(),
            name,
            options,
        });
    }
    Ok(out)
}

/// The selected option of each queue setting in a print ticket:
/// (setting id, option local name).
pub fn parse_ticket(xml: &str) -> Result<Vec<(&'static str, String)>, String> {
    let root = parse(xml)?;
    if !root.is(PSF, "PrintTicket") {
        return Err(err("not a PrintTicket document"));
    }
    let mut out = Vec::new();
    for (id, feature) in queue_features(&root)? {
        let mut options = feature.children_named(PSF, "Option");
        let (Some(option), None) = (options.next(), options.next()) else {
            return Err(err(format!("{id} must select exactly one option")));
        };
        let Some((_, name)) = &option.name else {
            return Err(err(format!("{id} selects an unnamed option")));
        };
        if !is_safe_name(name) {
            return Err(err(format!("unsafe option name {name} in {id}")));
        }
        out.push((id, name.clone()));
    }
    Ok(out)
}

/// Check `wanted` (setting id, option name) against what the queue offers
/// and return the matching features and options, in `wanted` order.
pub fn plan_changes<'a>(
    offered: &'a [QueueFeature],
    wanted: &[(&str, &str)],
) -> Result<Vec<(&'a QueueFeature, &'a QueueOption)>, String> {
    let mut out: Vec<(&QueueFeature, &QueueOption)> = Vec::new();
    for (id, option) in wanted {
        let feature = offered
            .iter()
            .find(|f| f.id == *id)
            .ok_or_else(|| format!("the queue does not offer {id}"))?;
        let option = feature
            .option(option)
            .ok_or_else(|| format!("{id} has no option {option} on this queue"))?;
        if out.iter().any(|(f, _)| f.id == feature.id) {
            return Err(format!("{id} is set twice"));
        }
        out.push((feature, option));
    }
    Ok(out)
}

fn escape_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A delta print ticket that selects the given options.
pub fn delta_ticket(changes: &[(&QueueFeature, &QueueOption)]) -> Result<String, String> {
    let mut uris: Vec<&str> = Vec::new();
    for (feature, option) in changes {
        if !is_safe_name(&feature.name) || !is_safe_name(&option.name) {
            return Err(err("unsafe name in a change"));
        }
        for uri in [feature.ns.as_str(), option.ns.as_str()] {
            if uri.is_empty() || uri == PSF {
                return Err(err("a change outside the driver's namespace"));
            }
            if !uris.contains(&uri) {
                uris.push(uri);
            }
        }
    }
    let prefix = |uri: &str| format!("q{}", uris.iter().position(|u| *u == uri).unwrap_or(0));
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str(&format!("<psf:PrintTicket xmlns:psf=\"{PSF}\""));
    for (i, uri) in uris.iter().enumerate() {
        xml.push_str(&format!(" xmlns:q{i}=\"{}\"", escape_attr(uri)));
    }
    xml.push_str(" version=\"1\">\n");
    for (feature, option) in changes {
        xml.push_str(&format!(
            "  <psf:Feature name=\"{}:{}\">\n    <psf:Option name=\"{}:{}\"/>\n  </psf:Feature>\n",
            prefix(&feature.ns),
            feature.name,
            prefix(&option.ns),
            option.name
        ));
    }
    xml.push_str("</psf:PrintTicket>\n");
    Ok(xml)
}

/// Settings whose read-back value differs from the one written: (id,
/// wanted option, option found).
pub fn not_taken(
    wanted: &[(&str, &str)],
    read_back: &[(&'static str, String)],
) -> Vec<(String, String, String)> {
    wanted
        .iter()
        .filter_map(|(id, option)| {
            let got = read_back
                .iter()
                .find(|(i, _)| i == id)
                .map(|(_, o)| o.clone())
                .unwrap_or_else(|| "(missing)".to_string());
            (got != *option).then(|| (id.to_string(), option.to_string(), got))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

/// Whose settings a write changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The current user's settings for the queue (`SetPrinter` level 9).
    CurrentUser,
    /// The queue's default for every user (`SetPrinter` level 8). Needs
    /// administrator rights.
    AllUsers,
}

/// The queue settings of one queue as Windows has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueSettings {
    pub features: Vec<QueueFeature>,
    /// Selected option per setting id.
    pub selected: Vec<(&'static str, String)>,
    /// Where the devmode came from: 9 (this user), 8 (queue default) or 2.
    pub level: u32,
}

impl QueueSettings {
    pub fn selected(&self, id: &str) -> Option<&str> {
        self.selected
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, o)| o.as_str())
    }

    pub fn feature(&self, id: &str) -> Option<&QueueFeature> {
        self.features.iter().find(|f| f.id == id)
    }
}

/// Result of [`write`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteReport {
    /// Settings that did not take: (id, wanted, found after the write).
    pub not_taken: Vec<(String, String, String)>,
    /// Queue settings not asked for whose value changed (Windows resolved a
    /// constraint): (id, before, after).
    pub also_changed: Vec<(String, String, String)>,
    pub after: QueueSettings,
}

#[cfg(windows)]
pub use win::{read, read_scope, write};

/// Error text for a failed spooler call. `every_user` says that the call
/// asked for the right to change the queue itself.
#[cfg(any(windows, test))]
fn call_error(what: &str, code: u32, every_user: bool) -> String {
    const ERROR_ACCESS_DENIED: u32 = 5;
    let error = io::Error::from_raw_os_error(code as i32);
    let hint = if every_user && code == ERROR_ACCESS_DENIED {
        ". Changing the settings for every user needs the Manage Printers right: run this as \
         administrator"
    } else {
        ""
    };
    format!("{what}: {error}{hint}")
}

/// The change was made, but whether it is in effect is not known.
#[cfg(any(windows, test))]
pub(crate) fn read_back_error(done: &str, cause: &str) -> String {
    format!(
        "{done}, but reading the settings back to check them failed: {cause}. The queue may \
         already have the new settings, so read them again before you repeat the change \
         (`wrongta-tool queue-settings`)."
    )
}

/// Why a queue has no usable devmode at one level.
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
enum LevelError {
    /// This user cannot read the level, or it holds no valid devmode.
    Unusable(String),
    /// Windows has data at this level, but reading it failed.
    NotRead(String),
}

/// The devmode that applies for `scope`: level 9 then 8 then 2 for the
/// current user, 8 then 2 for every user. For every user a failed level 8
/// read is an error: level 2 is only used when the queue has no level 8
/// devmode, so another scope's devmode is never shown as the default for
/// every user.
///
/// For the current user a level that cannot be used is skipped, so that
/// somebody with a damaged devmode can still save. With `to_write` the
/// exception is a level 9 devmode that exists and could not be read: the
/// change would then start from the queue's default, and saving it would
/// reset every other choice of this user.
#[cfg(any(windows, test))]
fn effective_devmode(
    scope: Scope,
    to_write: bool,
    mut read: impl FnMut(u32) -> Result<Option<Vec<u8>>, LevelError>,
) -> Result<(u32, Vec<u8>), String> {
    let levels: &[u32] = match scope {
        Scope::CurrentUser => &[9, 8, 2],
        Scope::AllUsers => &[8, 2],
    };
    let mut last_error = None;
    for &level in levels {
        match read(level) {
            Ok(Some(devmode)) => return Ok((level, devmode)),
            Ok(None) => {}
            Err(LevelError::Unusable(e) | LevelError::NotRead(e)) if scope == Scope::AllUsers => {
                return Err(e)
            }
            Err(LevelError::NotRead(e)) if to_write && level == 9 => {
                return Err(format!("your own settings of this queue could not be read: {e}"))
            }
            // A level this user may not read: try the next one.
            Err(LevelError::Unusable(e) | LevelError::NotRead(e)) => last_error = Some(e),
        }
    }
    Err(last_error.unwrap_or_else(|| "the queue has no devmode".into()))
}

/// Queue settings need Windows.
#[cfg(not(windows))]
pub fn read(_queue: &str) -> Result<QueueSettings, String> {
    Err("the queue's Windows settings exist only on Windows".into())
}

/// Queue settings need Windows.
#[cfg(not(windows))]
pub fn read_scope(_queue: &str, _scope: Scope) -> Result<QueueSettings, String> {
    Err("the queue's Windows settings exist only on Windows".into())
}

/// Queue settings need Windows.
#[cfg(not(windows))]
pub fn write(_queue: &str, _scope: Scope, _wanted: &[(&str, &str)]) -> Result<WriteReport, String> {
    Err("the queue's Windows settings exist only on Windows".into())
}

/// Settings whose selected option changed between `before` and `after`,
/// leaving out `asked`.
pub(crate) fn changed_besides(
    before: &[(&'static str, String)],
    after: &[(&'static str, String)],
    asked: &[(&str, &str)],
) -> Vec<(String, String, String)> {
    after
        .iter()
        .filter(|(id, _)| !asked.iter().any(|(a, _)| a == id))
        .filter_map(|(id, now)| {
            let was = before.iter().find(|(i, _)| i == id).map(|(_, o)| o.as_str());
            (was != Some(now.as_str())).then(|| {
                (id.to_string(), was.unwrap_or("(missing)").to_string(), now.clone())
            })
        })
        .collect()
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Graphics::Printing::{
        ClosePrinter, GetPrinterW, OpenPrinterW, SetPrinterW, PRINTER_ACCESS_ADMINISTER,
        PRINTER_ACCESS_USE, PRINTER_DEFAULTSW, PRINTER_HANDLE, PRINTER_INFO_2W, PRINTER_INFO_8W,
        PRINTER_INFO_9W,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    use super::{
        call_error, changed_besides, delta_ticket, not_taken, parse_capabilities, parse_ticket,
        plan_changes, read_back_error, LevelError, QueueSettings, Scope, WriteReport, MAX_XML_BYTES,
    };
    use crate::spooler::{read_sized, SizedError, SizedRead};

    type Hresult = i32;
    type Bstr = *mut u16;
    type Provider = *mut c_void;

    // prntvpt.h, with the system calling convention.
    type PtOpenProvider = unsafe extern "system" fn(*const u16, u32, *mut Provider) -> Hresult;
    type PtCloseProvider = unsafe extern "system" fn(Provider) -> Hresult;
    type PtGetPrintCapabilities =
        unsafe extern "system" fn(Provider, *mut c_void, *mut c_void, *mut Bstr) -> Hresult;
    type PtConvertDevModeToPrintTicket =
        unsafe extern "system" fn(Provider, u32, *const c_void, u32, *mut c_void) -> Hresult;
    type PtConvertPrintTicketToDevMode = unsafe extern "system" fn(
        Provider,
        *mut c_void,
        u32,
        u32,
        *mut u32,
        *mut *mut c_void,
        *mut Bstr,
    ) -> Hresult;
    type PtMergeAndValidatePrintTicket = unsafe extern "system" fn(
        Provider,
        *mut c_void,
        *mut c_void,
        u32,
        *mut c_void,
        *mut Bstr,
    ) -> Hresult;
    type PtReleaseMemory = unsafe extern "system" fn(*mut c_void) -> Hresult;
    // objbase.h / oleauto.h
    type CreateStreamOnHGlobal = unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> Hresult;
    type CoInitializeEx = unsafe extern "system" fn(*const c_void, u32) -> Hresult;
    type CoUninitialize = unsafe extern "system" fn();
    type SysFreeString = unsafe extern "system" fn(Bstr);

    /// kPTJobScope: the whole ticket (job, document and page features).
    const SCOPE_JOB: u32 = 2;
    /// EDefaultDevmodeType.
    const USER_DEFAULT_DEVMODE: u32 = 0;
    const PRINTER_DEFAULT_DEVMODE: u32 = 1;
    const COINIT_APARTMENTTHREADED: u32 = 2;
    const RPC_E_CHANGED_MODE: Hresult = 0x8001_0106_u32 as i32;
    const STREAM_SEEK_SET: u32 = 0;
    const STREAM_SEEK_END: u32 = 2;
    /// Largest devmode accepted (DEVMODEW plus driver extra).
    const MAX_DEVMODE: usize = 64 * 1024;

    struct Api {
        open: PtOpenProvider,
        close: PtCloseProvider,
        caps: PtGetPrintCapabilities,
        to_ticket: PtConvertDevModeToPrintTicket,
        to_devmode: PtConvertPrintTicketToDevMode,
        merge: PtMergeAndValidatePrintTicket,
        release: PtReleaseMemory,
        stream: CreateStreamOnHGlobal,
        co_init: CoInitializeEx,
        co_uninit: CoUninitialize,
        free_bstr: SysFreeString,
    }

    fn load(dll: &str) -> Option<*mut c_void> {
        let name: Vec<u16> = dll.encode_utf16().chain(Some(0)).collect();
        // SAFETY: NUL-terminated name, System32 only. Never freed, so the
        // function pointers stay valid for the life of the process.
        let module =
            unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        (!module.is_null()).then_some(module)
    }

    fn api() -> Result<&'static Api, String> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| {
            let pt = load("prntvpt.dll")?;
            let ole = load("ole32.dll")?;
            let oleaut = load("oleaut32.dll")?;
            type Export = unsafe extern "system" fn() -> isize;
            // SAFETY: valid modules, NUL-terminated export names.
            let get = |m: *mut c_void, name: &std::ffi::CStr| unsafe {
                GetProcAddress(m, name.as_ptr().cast())
            };
            let f: [Export; 11] = [
                get(pt, c"PTOpenProvider")?,
                get(pt, c"PTCloseProvider")?,
                get(pt, c"PTGetPrintCapabilities")?,
                get(pt, c"PTConvertDevModeToPrintTicket")?,
                get(pt, c"PTConvertPrintTicketToDevMode")?,
                get(pt, c"PTMergeAndValidatePrintTicket")?,
                get(pt, c"PTReleaseMemory")?,
                get(ole, c"CreateStreamOnHGlobal")?,
                get(ole, c"CoInitializeEx")?,
                get(ole, c"CoUninitialize")?,
                get(oleaut, c"SysFreeString")?,
            ];
            // SAFETY: the exports have exactly these signatures
            // (prntvpt.h, objbase.h, oleauto.h), system calling convention.
            Some(unsafe {
                use std::mem::transmute as t;
                Api {
                    open: t::<Export, PtOpenProvider>(f[0]),
                    close: t::<Export, PtCloseProvider>(f[1]),
                    caps: t::<Export, PtGetPrintCapabilities>(f[2]),
                    to_ticket: t::<Export, PtConvertDevModeToPrintTicket>(f[3]),
                    to_devmode: t::<Export, PtConvertPrintTicketToDevMode>(f[4]),
                    merge: t::<Export, PtMergeAndValidatePrintTicket>(f[5]),
                    release: t::<Export, PtReleaseMemory>(f[6]),
                    stream: t::<Export, CreateStreamOnHGlobal>(f[7]),
                    co_init: t::<Export, CoInitializeEx>(f[8]),
                    co_uninit: t::<Export, CoUninitialize>(f[9]),
                    free_bstr: t::<Export, SysFreeString>(f[10]),
                }
            })
        })
        .as_ref()
        .ok_or_else(|| "the Windows print ticket API (prntvpt.dll) is not available".to_string())
    }

    fn hr_error(what: &str, hr: Hresult, api: &Api, message: Bstr) -> String {
        let mut text = format!("{what} failed (0x{:08X})", hr as u32);
        if !message.is_null() {
            // SAFETY: a BSTR from the API is NUL-terminated; read at most
            // 1024 units.
            let units: Vec<u16> = (0..1024)
                .map(|i| unsafe { *message.add(i) })
                .take_while(|&u| u != 0)
                .collect();
            let detail = super::clean_label(&String::from_utf16_lossy(&units));
            if !detail.is_empty() {
                text.push_str(": ");
                text.push_str(&detail);
            }
            // SAFETY: allocated by the API for the caller to free.
            unsafe { (api.free_bstr)(message) };
        }
        text
    }

    /// COM for the calling thread, undone on drop when this call did it.
    struct Com<'a>(&'a Api, bool);

    impl<'a> Com<'a> {
        fn init(api: &'a Api) -> Result<Self, String> {
            // SAFETY: no preconditions; reserved pointer is null.
            let hr = unsafe { (api.co_init)(null(), COINIT_APARTMENTTHREADED) };
            if hr >= 0 {
                Ok(Com(api, true))
            } else if hr == RPC_E_CHANGED_MODE {
                // Already initialised as a multithreaded apartment.
                Ok(Com(api, false))
            } else {
                Err(format!("CoInitializeEx failed (0x{:08X})", hr as u32))
            }
        }
    }

    impl Drop for Com<'_> {
        fn drop(&mut self) {
            if self.1 {
                // SAFETY: balances the successful CoInitializeEx above.
                unsafe { (self.0.co_uninit)() };
            }
        }
    }

    /// IStream methods used here (objidl.h vtable order).
    #[repr(C)]
    struct StreamVtbl {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        read: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> Hresult,
        write: unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut u32) -> Hresult,
        seek: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> Hresult,
    }

    /// An in-memory IStream, released on drop.
    struct Stream(*mut c_void);

    impl Stream {
        fn new(api: &Api) -> Result<Self, String> {
            let mut p = null_mut();
            // SAFETY: null HGLOBAL asks for a new one, deleted on release.
            let hr = unsafe { (api.stream)(null_mut(), 1, &mut p) };
            if hr < 0 || p.is_null() {
                return Err(format!("CreateStreamOnHGlobal failed (0x{:08X})", hr as u32));
            }
            Ok(Stream(p))
        }

        fn vtbl(&self) -> &StreamVtbl {
            // SAFETY: a COM object starts with its vtable pointer.
            unsafe { &**(self.0 as *const *const StreamVtbl) }
        }

        fn with_bytes(api: &Api, bytes: &[u8]) -> Result<Self, String> {
            let s = Self::new(api)?;
            let len = u32::try_from(bytes.len()).map_err(|_| "ticket too large".to_string())?;
            let mut written = 0u32;
            // SAFETY: `bytes` readable for `len` bytes.
            let hr = unsafe { (s.vtbl().write)(s.0, bytes.as_ptr().cast(), len, &mut written) };
            if hr < 0 || written != len {
                return Err("cannot write the ticket stream".into());
            }
            s.rewind()?;
            Ok(s)
        }

        fn rewind(&self) -> Result<u64, String> {
            let mut pos = 0u64;
            // SAFETY: valid stream.
            let hr = unsafe { (self.vtbl().seek)(self.0, 0, STREAM_SEEK_SET, &mut pos) };
            if hr < 0 {
                return Err("cannot seek the ticket stream".into());
            }
            Ok(pos)
        }

        /// The whole content as UTF-8 text (Print Schema documents are
        /// UTF-8 from these APIs).
        fn text(&self) -> Result<String, String> {
            let mut end = 0u64;
            // SAFETY: valid stream.
            let hr = unsafe { (self.vtbl().seek)(self.0, 0, STREAM_SEEK_END, &mut end) };
            if hr < 0 {
                return Err("cannot size the ticket stream".into());
            }
            let len = usize::try_from(end)
                .ok()
                .filter(|&n| n <= MAX_XML_BYTES)
                .ok_or_else(|| "print schema document too large".to_string())?;
            self.rewind()?;
            let mut buf = vec![0u8; len];
            let mut filled = 0usize;
            while filled < len {
                let mut got = 0u32;
                let want = u32::try_from(len - filled).unwrap_or(u32::MAX);
                // SAFETY: `buf[filled..]` writable for `want` bytes.
                let hr = unsafe {
                    (self.vtbl().read)(self.0, buf[filled..].as_mut_ptr().cast(), want, &mut got)
                };
                if hr < 0 || got == 0 {
                    return Err("cannot read the ticket stream".into());
                }
                filled += got as usize;
            }
            String::from_utf8(buf).map_err(|_| "print schema document is not UTF-8".to_string())
        }
    }

    impl Drop for Stream {
        fn drop(&mut self) {
            // SAFETY: we own one reference.
            unsafe { (self.vtbl().release)(self.0) };
        }
    }

    struct ProviderHandle<'a>(&'a Api, Provider);

    impl<'a> ProviderHandle<'a> {
        fn open(api: &'a Api, queue: &str) -> Result<Self, String> {
            let name: Vec<u16> = queue.encode_utf16().chain(Some(0)).collect();
            let mut p = null_mut();
            // SAFETY: NUL-terminated name, valid out pointer.
            let hr = unsafe { (api.open)(name.as_ptr(), 1, &mut p) };
            if hr < 0 || p.is_null() {
                return Err(format!("PTOpenProvider({queue}) failed (0x{:08X})", hr as u32));
            }
            Ok(ProviderHandle(api, p))
        }

        fn capabilities(&self) -> Result<String, String> {
            let out = Stream::new(self.0)?;
            let mut message = null_mut();
            // SAFETY: open provider, no base ticket, valid stream.
            let hr = unsafe { (self.0.caps)(self.1, null_mut(), out.0, &mut message) };
            if hr < 0 {
                return Err(hr_error("PTGetPrintCapabilities", hr, self.0, message));
            }
            if !message.is_null() {
                // SAFETY: allocated by the API for the caller.
                unsafe { (self.0.free_bstr)(message) };
            }
            out.text()
        }

        fn ticket_of(&self, devmode: &[u8]) -> Result<String, String> {
            let out = Stream::new(self.0)?;
            let len = u32::try_from(devmode.len()).map_err(|_| "devmode too large".to_string())?;
            // SAFETY: `devmode` is a complete DEVMODEW of `len` bytes.
            let hr = unsafe { (self.0.to_ticket)(self.1, len, devmode.as_ptr().cast(), SCOPE_JOB, out.0) };
            if hr < 0 {
                return Err(hr_error("PTConvertDevModeToPrintTicket", hr, self.0, null_mut()));
            }
            out.text()
        }

        fn merge(&self, base: &str, delta: &str) -> Result<Stream, String> {
            let base = Stream::with_bytes(self.0, base.as_bytes())?;
            let delta = Stream::with_bytes(self.0, delta.as_bytes())?;
            let out = Stream::new(self.0)?;
            let mut message = null_mut();
            // SAFETY: open provider and valid streams.
            let hr = unsafe { (self.0.merge)(self.1, base.0, delta.0, SCOPE_JOB, out.0, &mut message) };
            if hr < 0 {
                return Err(hr_error("PTMergeAndValidatePrintTicket", hr, self.0, message));
            }
            if !message.is_null() {
                // SAFETY: allocated by the API for the caller.
                unsafe { (self.0.free_bstr)(message) };
            }
            out.rewind()?;
            Ok(out)
        }

        /// The devmode of `ticket`, owned by the API until released.
        fn devmode_of(&self, ticket: &Stream, base_type: u32) -> Result<ApiDevmode<'a>, String> {
            let mut size = 0u32;
            let mut devmode = null_mut();
            let mut message = null_mut();
            // SAFETY: open provider, valid stream and out pointers.
            let hr = unsafe {
                (self.0.to_devmode)(
                    self.1,
                    ticket.0,
                    base_type,
                    SCOPE_JOB,
                    &mut size,
                    &mut devmode,
                    &mut message,
                )
            };
            if hr < 0 || devmode.is_null() {
                return Err(hr_error("PTConvertPrintTicketToDevMode", hr, self.0, message));
            }
            if !message.is_null() {
                // SAFETY: allocated by the API for the caller.
                unsafe { (self.0.free_bstr)(message) };
            }
            let owned = ApiDevmode(self.0, devmode);
            // SAFETY: the API returned `size` readable bytes at `devmode`.
            let bytes = unsafe { std::slice::from_raw_parts(devmode.cast::<u8>(), size as usize) };
            check_devmode(bytes)?;
            Ok(owned)
        }
    }

    impl Drop for ProviderHandle<'_> {
        fn drop(&mut self) {
            // SAFETY: opened by PTOpenProvider, closed once.
            unsafe { (self.0.close)(self.1) };
        }
    }

    /// A devmode allocated by PTConvertPrintTicketToDevMode.
    struct ApiDevmode<'a>(&'a Api, *mut c_void);

    impl Drop for ApiDevmode<'_> {
        fn drop(&mut self) {
            // SAFETY: allocated by the API, released once.
            unsafe { (self.0.release)(self.1) };
        }
    }

    /// Length of a DEVMODEW (dmSize + dmDriverExtra) if `bytes` holds a
    /// complete one.
    fn check_devmode(bytes: &[u8]) -> Result<usize, String> {
        if bytes.len() < 72 {
            return Err("devmode too short".into());
        }
        let size = usize::from(u16::from_le_bytes([bytes[68], bytes[69]]));
        let extra = usize::from(u16::from_le_bytes([bytes[70], bytes[71]]));
        let total = size + extra;
        if size < 72 || total > bytes.len() || total > MAX_DEVMODE {
            return Err("devmode size fields do not fit".into());
        }
        Ok(total)
    }

    /// A queue opened with the given access, closed on drop.
    struct Queue(PRINTER_HANDLE);

    impl Queue {
        fn open(name: &str, access: u32) -> Result<Self, String> {
            let name_w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            let defaults = PRINTER_DEFAULTSW {
                pDatatype: null_mut(),
                pDevMode: null_mut(),
                DesiredAccess: access,
            };
            let mut handle = PRINTER_HANDLE::default();
            // SAFETY: NUL-terminated name and valid pointers.
            if unsafe { OpenPrinterW(name_w.as_ptr(), &mut handle, &defaults) } == 0 {
                // SAFETY: no preconditions.
                let code = unsafe { GetLastError() };
                return Err(call_error(
                    &format!("cannot open queue {name}"),
                    code,
                    access & PRINTER_ACCESS_ADMINISTER != 0,
                ));
            }
            Ok(Queue(handle))
        }

        /// The devmode of `level` (2, 8 or 9) as owned bytes, `None` when
        /// that level has none.
        fn devmode(&self, level: u32) -> Result<Option<Vec<u8>>, LevelError> {
            const MAX_BYTES: u32 = 4 * MAX_DEVMODE as u32 + 64 * 1024;
            let failed = |code| call_error(&format!("GetPrinter level {level} failed"), code, false);
            let read = read_sized(MAX_BYTES, |data, size, needed| {
                // SAFETY: `data` is writable for `size` bytes and 8-byte
                // aligned, or null with size 0 for the size query.
                if unsafe { GetPrinterW(self.0, level, data, size, needed) } == 0 {
                    // SAFETY: no preconditions.
                    Err(unsafe { GetLastError() })
                } else {
                    Ok(())
                }
            });
            let unusable_size = || {
                LevelError::Unusable(format!("GetPrinter level {level} returned an unusable size"))
            };
            match read {
                Ok(SizedRead { size: 0, .. }) | Err(SizedError::TooLarge) => Err(unusable_size()),
                Ok(SizedRead { buf, size, .. }) => {
                    Self::devmode_in(level, &buf, size).map_err(LevelError::Unusable)
                }
                Err(SizedError::Query(code)) => Err(LevelError::Unusable(failed(code))),
                Err(SizedError::Read(code)) => Err(LevelError::NotRead(failed(code))),
            }
        }

        /// The devmode in the first `size` bytes of `buf`, which GetPrinter
        /// filled for `level`.
        fn devmode_in(level: u32, buf: &[u64], size: u32) -> Result<Option<Vec<u8>>, String> {
            let bytes = size as usize;
            // SAFETY: the buffer starts with the level's structure, which
            // fits (checked against its size).
            let ptr = unsafe {
                match level {
                    9 if bytes >= size_of::<PRINTER_INFO_9W>() => {
                        (*buf.as_ptr().cast::<PRINTER_INFO_9W>()).pDevMode.cast::<u8>()
                    }
                    8 if bytes >= size_of::<PRINTER_INFO_8W>() => {
                        (*buf.as_ptr().cast::<PRINTER_INFO_8W>()).pDevMode.cast::<u8>()
                    }
                    2 if bytes >= size_of::<PRINTER_INFO_2W>() => {
                        (*buf.as_ptr().cast::<PRINTER_INFO_2W>()).pDevMode.cast::<u8>()
                    }
                    _ => return Err(format!("GetPrinter level {level} returned too little")),
                }
            };
            if ptr.is_null() {
                return Ok(None);
            }
            // Only read inside the buffer.
            let start = buf.as_ptr() as usize;
            let at = (ptr as usize)
                .checked_sub(start)
                .filter(|&at| at < bytes)
                .ok_or_else(|| format!("GetPrinter level {level}: devmode outside the buffer"))?;
            // SAFETY: `buf` holds `bytes` initialised bytes.
            let all = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), bytes) };
            let total = check_devmode(&all[at..])?;
            Ok(Some(all[at..at + total].to_vec()))
        }

        /// See [`super::effective_devmode`].
        fn effective_devmode(&self, scope: Scope, to_write: bool) -> Result<(u32, Vec<u8>), String> {
            super::effective_devmode(scope, to_write, |level| self.devmode(level))
        }
    }

    impl Drop for Queue {
        fn drop(&mut self) {
            // SAFETY: opened by OpenPrinterW, closed once.
            unsafe { ClosePrinter(self.0) };
        }
    }

    fn read_with(
        provider: &ProviderHandle<'_>,
        queue: &Queue,
        scope: Scope,
        to_write: bool,
    ) -> Result<QueueSettings, String> {
        let features = parse_capabilities(&provider.capabilities()?)?;
        let (level, devmode) = queue.effective_devmode(scope, to_write)?;
        let selected = parse_ticket(&provider.ticket_of(&devmode)?)?;
        Ok(QueueSettings {
            features,
            selected,
            level,
        })
    }

    /// The queue settings of `queue` as the current user prints with them.
    pub fn read(queue: &str) -> Result<QueueSettings, String> {
        read_scope(queue, Scope::CurrentUser)
    }

    /// The queue settings of `queue` for `scope`: the current user's own
    /// (`GetPrinter` level 9, else the default) or the queue's default for
    /// every user (level 8, else level 2 when the queue has no level 8
    /// devmode). Reading needs no administrator rights.
    pub fn read_scope(queue: &str, scope: Scope) -> Result<QueueSettings, String> {
        let api = api()?;
        let _com = Com::init(api)?;
        let provider = ProviderHandle::open(api, queue)?;
        let handle = Queue::open(queue, PRINTER_ACCESS_USE)?;
        read_with(&provider, &handle, scope, false)
    }

    /// Select `wanted` (setting id, option name) in the queue's settings
    /// for `scope`, then read them back.
    pub fn write(queue: &str, scope: Scope, wanted: &[(&str, &str)]) -> Result<WriteReport, String> {
        if wanted.is_empty() {
            return Err("nothing to change".into());
        }
        let api = api()?;
        let _com = Com::init(api)?;
        let provider = ProviderHandle::open(api, queue)?;
        let (access, level, base_type) = match scope {
            Scope::CurrentUser => (PRINTER_ACCESS_USE, 9, USER_DEFAULT_DEVMODE),
            Scope::AllUsers => (
                PRINTER_ACCESS_ADMINISTER | PRINTER_ACCESS_USE,
                8,
                PRINTER_DEFAULT_DEVMODE,
            ),
        };
        let handle = Queue::open(queue, access)?;
        let before = read_with(&provider, &handle, scope, true)?;
        let changes = plan_changes(&before.features, wanted)?;
        let delta = delta_ticket(&changes)?;
        let (_, devmode) = handle.effective_devmode(scope, true)?;
        let base = provider.ticket_of(&devmode)?;
        let merged = provider.merge(&base, &delta)?;
        let new_devmode = provider.devmode_of(&merged, base_type)?;
        let ok = if level == 9 {
            let info = PRINTER_INFO_9W {
                pDevMode: new_devmode.1.cast(),
            };
            // SAFETY: open handle; `info` points at a checked devmode that
            // lives until `new_devmode` is dropped.
            unsafe { SetPrinterW(handle.0, 9, (&info as *const PRINTER_INFO_9W).cast(), 0) }
        } else {
            let info = PRINTER_INFO_8W {
                pDevMode: new_devmode.1.cast(),
            };
            // SAFETY: as above, level 8 with administer access.
            unsafe { SetPrinterW(handle.0, 8, (&info as *const PRINTER_INFO_8W).cast(), 0) }
        };
        if ok == 0 {
            // SAFETY: no preconditions.
            let code = unsafe { GetLastError() };
            return Err(call_error(
                &format!("SetPrinter level {level} for {queue} failed"),
                code,
                scope == Scope::AllUsers,
            ));
        }
        drop(new_devmode);
        let after = read_with(&provider, &handle, scope, true)
            .map_err(|e| read_back_error("Windows accepted the change", &e))?;
        Ok(WriteReport {
            not_taken: not_taken(wanted, &after.selected),
            also_changed: changed_besides(&before.selected, &after.selected, wanted),
            after,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This shortened example preserves the structure and feature names
    /// of the RP332 queues' PrintCapabilities.
    const CAPS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<psf:PrintCapabilities xmlns:psf="http://schemas.microsoft.com/windows/2003/08/printing/printschemaframework" xmlns:psk="http://schemas.microsoft.com/windows/2003/08/printing/printschemakeywords" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:ns0000="http://schemas.microsoft.com/windows/printing/oemdriverpt/Rongta_Receipt_80mm" version="1">
  <psf:Feature name="psk:PageMediaSize">
    <psf:Option name="ns0000:Roll80"/>
  </psf:Feature>
  <psf:Feature name="ns0000:Borders"><psf:Option name="ns0000:On"/></psf:Feature>
  <psf:Feature name="ns0000:PagePaperCut">
    <psf:Property name="psk:DisplayName"><psf:Value xsi:type="xsd:string">Paper Cut</psf:Value></psf:Property>
    <psf:Option name="ns0000:PartialAfterPage">
      <psf:Property name="psk:DisplayName"><psf:Value xsi:type="xsd:string">Partial cut after each page</psf:Value></psf:Property>
    </psf:Option>
    <psf:Option name="ns0000:NoCut">
      <psf:Property name="psk:DisplayName"><psf:Value xsi:type="xsd:string">Do not cut</psf:Value></psf:Property>
    </psf:Option>
  </psf:Feature>
  <psf:Feature name="ns0000:JobBuzzer">
    <psf:Property name="psk:DisplayName"><psf:Value xsi:type="xsd:string">Buzzer &amp; beep</psf:Value></psf:Property>
    <psf:Option name="ns0000:V0"/>
    <psf:Option name="ns0000:V1"><psf:Property name="psk:DisplayName"><psf:Value xsi:type="xsd:string">Once</psf:Value></psf:Property></psf:Option>
  </psf:Feature>
  <!-- a comment -->
  <psf:Feature name="ns0000:DocumentCodePage">
    <psf:Option name="ns0000:V0"/><psf:Option name="ns0000:V16"/>
  </psf:Feature>
</psf:PrintCapabilities>
"#;

    const TICKET: &str = r#"<?xml version="1.0"?>
<psf:PrintTicket xmlns:psf="http://schemas.microsoft.com/windows/2003/08/printing/printschemaframework" xmlns:psk="http://schemas.microsoft.com/windows/2003/08/printing/printschemakeywords" xmlns:a="http://schemas.microsoft.com/windows/printing/oemdriverpt/Rongta_Receipt_80mm" version="1">
  <psf:Feature name="psk:PageMediaSize"><psf:Option name="a:Roll80"/></psf:Feature>
  <psf:Feature name="a:PagePaperCut"><psf:Option name="a:NoCut"/></psf:Feature>
  <psf:Feature name="a:JobBuzzer"><psf:Option name="a:V1"/></psf:Feature>
  <psf:Feature name="a:DocumentCodePage"><psf:Option name="a:V16"/></psf:Feature>
</psf:PrintTicket>"#;

    #[test]
    fn ticket_names_map_to_the_queue_settings() {
        let ns = "urn:x";
        assert_eq!(ticket_setting(ns, "PagePaperCut").unwrap().id, "cut_mode");
        assert_eq!(ticket_setting(ns, "JobFeedAfterPrint").unwrap().id, "feed_mm");
        assert_eq!(ticket_setting(ns, "DocumentInverse").unwrap().id, "inverse");
        assert_eq!(ticket_setting(ns, "Font").unwrap().id, "font");
        // Standard namespaces, other features, printer properties and
        // near misses do not match.
        assert!(ticket_setting(PSK, "JobBuzzer").is_none());
        assert!(ticket_setting(PSF, "JobBuzzer").is_none());
        assert!(ticket_setting("", "JobBuzzer").is_none());
        assert!(ticket_setting(ns, "Borders").is_none());
        assert!(ticket_setting(ns, "JobCashDrawer").is_none());
        assert!(ticket_setting(ns, "PanelButtons").is_none());
        assert!(ticket_setting(ns, "XJobBuzzer").is_none());
        assert!(ticket_setting(ns, "JobBuzzerX").is_none());
        // Every print ticket setting has a name that maps back.
        for def in queue_defs().filter(|d| d.queue_store() == Some(QueueStore::PrintTicket)) {
            let name = format!("Document{}", def.queue_feature().unwrap());
            assert_eq!(ticket_setting(ns, &name).unwrap().id, def.id);
        }
    }

    #[test]
    fn capabilities_list_the_queue_settings_with_labels() {
        let caps = parse_capabilities(CAPS).unwrap();
        let ids: Vec<&str> = caps.iter().map(|f| f.id).collect();
        assert_eq!(ids, ["cut_mode", "buzzer", "code_page"]);
        let cut = &caps[0];
        assert_eq!(cut.name, "PagePaperCut");
        assert_eq!(cut.label, "Paper Cut");
        assert_eq!(cut.option_label("NoCut"), "Do not cut");
        assert!(cut.ns.ends_with("Rongta_Receipt_80mm"));
        assert_eq!(caps[1].label, "Buzzer & beep");
        // No display name: the option name.
        assert_eq!(caps[1].option_label("V0"), "V0");
        assert_eq!(caps[2].label, "DocumentCodePage");
    }

    #[test]
    fn ticket_gives_the_selected_options() {
        let selected = parse_ticket(TICKET).unwrap();
        assert_eq!(
            selected,
            vec![
                ("cut_mode", "NoCut".to_string()),
                ("buzzer", "V1".to_string()),
                ("code_page", "V16".to_string())
            ]
        );
        assert!(parse_ticket(CAPS).is_err());
        assert!(parse_capabilities(TICKET).is_err());
    }

    #[test]
    fn hostile_or_broken_documents_are_refused() {
        let head = format!("<psf:PrintTicket xmlns:psf=\"{PSF}\" xmlns:a=\"urn:a\">");
        let bad = [
            "<!DOCTYPE x [<!ENTITY e \"boom\">]><x/>".to_string(),
            format!("{head}<psf:Feature name=\"a:JobBuzzer\"><psf:Option name=\"a:V1\"/>"),
            format!("{head}<psf:Feature name=\"b:JobBuzzer\"><psf:Option name=\"a:V1\"/></psf:Feature></psf:PrintTicket>"),
            format!("{head}<psf:Feature name=\"a:JobBuzzer\"><psf:Option name=\"a:V1&quot;/&gt;\"/></psf:Feature></psf:PrintTicket>"),
            format!("{head}<psf:Feature name=\"a:JobBuzzer\"><psf:Option name=\"a:V1\"/><psf:Option name=\"a:V0\"/></psf:Feature></psf:PrintTicket>"),
            format!("{head}<psf:Feature name=\"a:JobBuzzer\"><psf:Option name=\"a:V1\"/></psf:Feature><psf:Feature name=\"a:DocumentBuzzer\"><psf:Option name=\"a:V0\"/></psf:Feature></psf:PrintTicket>"),
            format!("{head}&unknown;</psf:PrintTicket>"),
            format!("{head}</psf:PrintTicketX>"),
            format!("{head}</psf:PrintTicket><extra/>"),
            format!("{}{head}</psf:PrintTicket>", "<x>".repeat(0)) + &"<y>".repeat(70),
        ];
        for xml in &bad {
            assert!(parse_ticket(xml).is_err(), "{xml}");
        }
        let deep = format!("{head}{}{}</psf:PrintTicket>", "<a:x>".repeat(70), "</a:x>".repeat(70));
        assert!(parse_ticket(&deep).is_err());
        let huge = format!("{head}{}</psf:PrintTicket>", " ".repeat(MAX_XML_BYTES));
        assert!(parse_ticket(&huge).is_err());
        // Unrelated private features are ignored.
        let other = format!(
            "{head}<psf:Feature name=\"a:Borders\"><psf:Option name=\"a:On\"/></psf:Feature></psf:PrintTicket>"
        );
        assert_eq!(parse_ticket(&other).unwrap(), vec![]);
    }

    #[test]
    fn entities_and_cdata_are_read() {
        assert_eq!(unescape("a&lt;b&gt;&amp;&quot;&apos;&#65;&#x42;").unwrap(), "a<b>&\"'AB");
        assert!(unescape("&#0;").is_err());
        assert!(unescape("&#xD800;").is_err());
        assert!(unescape("&nbsp;").is_err());
        assert_eq!(unescape("&#x0000000041;&#0000000066;").unwrap(), "AB");
        for bad in ["&#+65;", "&#x+41;", "&#;", "&#x;", "&#-1;", "&;", "&#x110000;"] {
            assert!(unescape(bad).is_err(), "{bad}");
        }
        assert!(unescape(&format!("&#{}65;", "0".repeat(40))).is_err());
        let xml = format!(
            "<psf:PrintCapabilities xmlns:psf=\"{PSF}\" xmlns:psk=\"{PSK}\" xmlns:a=\"urn:a\">\
             <psf:Feature name=\"a:JobBuzzer\"><psf:Property name=\"psk:DisplayName\">\
             <psf:Value><![CDATA[Beep <now>]]></psf:Value></psf:Property>\
             <psf:Option name=\"a:V0\"/></psf:Feature></psf:PrintCapabilities>"
        );
        assert_eq!(parse_capabilities(&xml).unwrap()[0].label, "Beep <now>");
    }

    #[test]
    fn a_name_that_is_not_a_qname_matters_only_in_the_framework_namespace() {
        for name in ["some:free text", "", "a:b:c"] {
            let other = format!("<other name=\"{name}\"/></psf:PrintTicket>");
            let xml = TICKET.replace("</psf:PrintTicket>", &other);
            assert_eq!(parse_ticket(&xml), parse_ticket(TICKET), "{name}");
            let feature = format!("<psf:Feature name=\"{name}\"/></psf:PrintTicket>");
            assert!(parse_ticket(&TICKET.replace("</psf:PrintTicket>", &feature)).is_err());
        }
    }

    #[test]
    fn attributes_and_namespaces_are_limited() {
        let attributes = |count: usize| {
            let list: String = (0..count).map(|i| format!(" a{i}=\"\"")).collect();
            parse(&format!("<x{list}/>"))
        };
        assert!(attributes(MAX_ATTRIBUTES).is_ok());
        assert!(attributes(MAX_ATTRIBUTES + 1).is_err());

        let namespace = |len: usize| parse(&format!("<x xmlns=\"{}\"/>", "u".repeat(len)));
        assert!(namespace(MAX_NAMESPACE_LEN).is_ok());
        assert!(namespace(MAX_NAMESPACE_LEN + 1).is_err());

        // Declarations add up over nested elements and end with them.
        let element = |level: usize| {
            let list: String = (0..100).map(|i| format!(" xmlns:p{level}x{i}=\"u\"")).collect();
            format!("<x{list}>")
        };
        let nested = |levels: usize| {
            let open: String = (0..levels).map(element).collect();
            open + &"</x>".repeat(levels)
        };
        assert!(parse(&nested(2)).is_ok());
        assert!(parse(&nested(3)).is_err());
        assert!(parse(&format!("<r>{}</r>", nested(1).repeat(5))).is_ok());

        let options: String = (0..=MAX_OPTIONS)
            .map(|i| format!("<psf:Option name=\"ns0000:V{i}\"/>"))
            .collect();
        let caps = CAPS.replace("<psf:Option name=\"ns0000:V0\"/><psf:Option name=\"ns0000:V16\"/>", &options);
        assert!(parse_capabilities(&caps).unwrap_err().contains("too many options"));
    }

    #[test]
    fn a_user_devmode_that_exists_but_was_not_read_stops_a_write() {
        type Answer = Result<Option<Vec<u8>>, LevelError>;
        let unusable = || Err(LevelError::Unusable("no access".into()));
        let not_read = || Err(LevelError::NotRead("busy".into()));
        let own = || Ok(Some(vec![9]));
        let default = || Ok(Some(vec![8]));
        let choose = |scope, to_write, nine: Answer, eight: Answer| {
            let mut levels = [(9, Some(nine)), (8, Some(eight)), (2, Some(Ok(Some(vec![2]))))];
            effective_devmode(scope, to_write, |level| {
                let answer = levels.iter_mut().find(|(l, _)| *l == level).unwrap();
                answer.1.take().unwrap()
            })
        };
        let user = Scope::CurrentUser;
        for to_write in [false, true] {
            assert_eq!(choose(user, to_write, own(), default()), Ok((9, vec![9])));
            // A user without own settings, or with a damaged devmode.
            assert_eq!(choose(user, to_write, Ok(None), default()), Ok((8, vec![8])));
            assert_eq!(choose(user, to_write, unusable(), default()), Ok((8, vec![8])));
            assert_eq!(choose(user, to_write, Ok(None), not_read()), Ok((2, vec![2])));
            // The default for every user never comes from another level.
            let all = Scope::AllUsers;
            assert_eq!(choose(all, to_write, own(), default()), Ok((8, vec![8])));
            assert_eq!(choose(all, to_write, own(), Ok(None)), Ok((2, vec![2])));
            assert_eq!(choose(all, to_write, own(), unusable()), Err("no access".into()));
            assert_eq!(choose(all, to_write, own(), not_read()), Err("busy".into()));
        }
        assert_eq!(choose(user, false, not_read(), default()), Ok((8, vec![8])));
        let error = choose(user, true, not_read(), default()).unwrap_err();
        assert!(error.contains("could not be read: busy"), "{error}");
    }

    #[test]
    fn call_errors_name_the_missing_right() {
        let error = call_error("cannot open queue Q", 5, true);
        assert!(error.starts_with("cannot open queue Q: "), "{error}");
        assert!(error.contains("os error 5"), "{error}");
        assert!(error.contains("Manage Printers"), "{error}");
        assert!(!call_error("x", 5, false).contains("Manage Printers"));
        assert!(!call_error("x", 1801, true).contains("Manage Printers"));
        let text = read_back_error("Windows accepted the change", "no answer");
        assert!(text.starts_with("Windows accepted the change, but"), "{text}");
        assert!(text.contains("no answer") && text.contains("queue-settings"), "{text}");
    }

    #[test]
    fn delta_ticket_selects_only_offered_options() {
        let caps = parse_capabilities(CAPS).unwrap();
        let changes = plan_changes(&caps, &[("buzzer", "V0"), ("cut_mode", "PartialAfterPage")]).unwrap();
        let xml = delta_ticket(&changes).unwrap();
        let back = parse_ticket(&xml).unwrap();
        assert_eq!(
            back,
            vec![
                ("buzzer", "V0".to_string()),
                ("cut_mode", "PartialAfterPage".to_string())
            ]
        );
        assert!(xml.contains("xmlns:q0=\"http://schemas.microsoft.com/windows/printing/oemdriverpt/Rongta_Receipt_80mm\""));
        assert!(plan_changes(&caps, &[("buzzer", "V9")]).is_err());
        assert!(plan_changes(&caps, &[("font", "V0")]).is_err());
        assert!(plan_changes(&caps, &[("buzzer", "V0"), ("buzzer", "V1")]).is_err());
        // A namespace with markup is escaped, never written raw.
        let mut odd = caps[1].clone();
        odd.ns = "urn:a\"><x".into();
        odd.options[0].ns = odd.ns.clone();
        let xml = delta_ticket(&[(&odd, &odd.options[0])]).unwrap();
        assert!(xml.contains("urn:a&quot;&gt;&lt;x"));
        assert_eq!(parse_ticket(&xml).unwrap(), vec![("buzzer", "V0".to_string())]);
        let mut unsafe_name = caps[1].clone();
        unsafe_name.options[0].name = "V0\"/>".into();
        assert!(delta_ticket(&[(&unsafe_name, &unsafe_name.options[0])]).is_err());
    }

    #[test]
    fn read_back_differences_are_reported() {
        let wanted = [("buzzer", "V1"), ("cut_mode", "NoCut")];
        let back = vec![("buzzer", "V1".to_string()), ("cut_mode", "PartialAfterPage".to_string())];
        assert_eq!(
            not_taken(&wanted, &back),
            vec![("cut_mode".into(), "NoCut".into(), "PartialAfterPage".into())]
        );
        let before = vec![("font", "V0".to_string()), ("buzzer", "V0".to_string())];
        let after = vec![("font", "V1".to_string()), ("buzzer", "V1".to_string())];
        assert_eq!(
            changed_besides(&before, &after, &[("buzzer", "V1")]),
            vec![("font".into(), "V0".into(), "V1".into())]
        );
    }
}
