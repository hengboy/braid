//! Read-only DOM element inspection (Element Grab) scripts, parsing and host-side clamping/redaction.
//!
//! Page scripts are always treated as untrusted input: every grabbed payload and hover preview is
//! passed through [`clamp_and_redact_grab_payload`] / [`clamp_and_redact_grab_hover`] in the Rust
//! host process before leaving `braid-browser`.

use std::collections::BTreeMap;

use braid_protocol::browser::{BrowserGrabHoverResponse, BrowserGrabPayload, BrowserGrabRect};
use serde_json::Value;

use crate::audit::{redact_sensitive_text, redact_url, truncate_utf8_bytes};
use crate::error::{BrowserError, BrowserResult};

/// Maximum UTF-8 byte length of [`BrowserGrabPayload::text_snippet`].
pub const MAX_TEXT_SNIPPET_BYTES: usize = 200;
/// Maximum UTF-8 byte length of [`BrowserGrabPayload::html_snippet`].
pub const MAX_HTML_SNIPPET_BYTES: usize = 4096;
/// Maximum UTF-8 byte length of [`BrowserGrabPayload::selector`].
pub const MAX_SELECTOR_BYTES: usize = 700;
/// Maximum UTF-8 byte length of [`BrowserGrabPayload::element_path`].
pub const MAX_ELEMENT_PATH_BYTES: usize = 900;
/// Maximum UTF-8 byte length of [`BrowserGrabPayload::nearby_text`].
pub const MAX_NEARBY_TEXT_BYTES: usize = 400;
/// Maximum number of CSS class names retained in [`BrowserGrabPayload::css_classes`].
pub const MAX_CSS_CLASSES: usize = 24;
/// Maximum number of React component names retained in [`BrowserGrabPayload::react_components`].
pub const MAX_REACT_COMPONENTS: usize = 6;
/// Maximum UTF-8 byte length of URL, title, source file and scalar labels.
const MAX_URL_BYTES: usize = 2048;
const MAX_TITLE_BYTES: usize = 300;
const MAX_TAG_OR_ROLE_BYTES: usize = 64;
const MAX_LABEL_BYTES: usize = 200;
const MAX_SOURCE_FILE_BYTES: usize = 512;
const MAX_STYLE_VALUE_BYTES: usize = 128;
const MAX_CLASS_OR_COMPONENT_BYTES: usize = 128;

/// The 16 computed CSS properties exposed by Element Grab.
pub const ALLOWED_COMPUTED_STYLE_KEYS: &[&str] = &[
    "display",
    "position",
    "width",
    "height",
    "padding",
    "margin",
    "fontSize",
    "fontWeight",
    "color",
    "backgroundColor",
    "borderRadius",
    "border",
    "gap",
    "flexDirection",
    "zIndex",
    "opacity",
];

/// Page-space clip rectangle returned alongside a grabbed element for element-cropped screenshots.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrabElementClip {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Shared read-only JS helpers for shadow-DOM deep hit-testing, ARIA naming and React Fiber source extraction.
const GRAB_COMMON_HELPERS_JS: &str = r#"
const deepElementFromPoint = (x, y) => {
  if (!Number.isFinite(x) || !Number.isFinite(y)) return null;
  let el = document.elementFromPoint(x, y);
  let depth = 0;
  while (el && el.shadowRoot && typeof el.shadowRoot.elementFromPoint === 'function' && depth < 32) {
    const inner = el.shadowRoot.elementFromPoint(x, y);
    if (!inner || inner === el) break;
    el = inner;
    depth += 1;
  }
  return el;
};

const cleanSourceFile = (source) => {
  if (!source || typeof source.fileName !== 'string' || !source.fileName.trim()) return null;
  let file = source.fileName.trim();
  file = file.replace(/^webpack-internal:\/\/\/\.\//i, '');
  file = file.replace(/^webpack:\/\/[^/]*\//i, '');
  file = file.replace(/^file:\/\//i, '');
  file = file.replace(/^\/@fs\//i, '/');
  const qIdx = file.indexOf('?');
  if (qIdx >= 0) file = file.slice(0, qIdx);
  const line = typeof source.lineNumber === 'number' && Number.isFinite(source.lineNumber) && source.lineNumber > 0
    ? Math.trunc(source.lineNumber)
    : null;
  return line ? `${file}:${line}` : file;
};

const isNoiseComponent = (name) => {
  if (!name || typeof name !== 'string') return true;
  const trimmed = name.trim();
  if (!trimmed || /^[a-z]/.test(trimmed)) return true;
  if (trimmed === 'Provider' || trimmed === 'Consumer' || trimmed === 'Fragment' || trimmed === 'Route') return true;
  if (trimmed.endsWith('.Provider') || trimmed.endsWith('.Consumer')) return true;
  if (trimmed === 'ContextProvider' || trimmed === 'ContextConsumer' || trimmed === 'React.Fragment') return true;
  return false;
};

const fiberDisplayName = (fiber) => {
  if (!fiber) return null;
  const t = fiber.type || fiber.elementType;
  if (!t || typeof t === 'string') return null;
  if (typeof t === 'function') return t.displayName || t.name || null;
  if (typeof t === 'object') {
    if (typeof t.displayName === 'string' && t.displayName) return t.displayName;
    if (typeof t.name === 'string' && t.name) return t.name;
    if (t.render && typeof t.render === 'function') return t.render.displayName || t.render.name || null;
    if (t.type) {
      if (typeof t.type === 'function') return t.type.displayName || t.type.name || null;
      if (typeof t.type === 'object') return t.type.displayName || t.type.name || null;
    }
  }
  return null;
};

const extractReactMeta = (el) => {
  const components = [];
  const seen = new Set();
  let sourceFile = null;
  if (!el || typeof el !== 'object') return { components, sourceFile };
  let fiber = null;
  try {
    const keys = Object.keys(el);
    for (const key of keys) {
      if (key.startsWith('__reactFiber$') || key.startsWith('__reactInternalInstance$')) {
        fiber = el[key];
        break;
      }
    }
  } catch (_) {}
  let cur = fiber;
  let steps = 0;
  while (cur && steps < 80) {
    if (!sourceFile) {
      sourceFile = cleanSourceFile(cur._debugSource) || cleanSourceFile(cur._debugOwner && cur._debugOwner._debugSource);
    }
    const name = fiberDisplayName(cur);
    if (name && !isNoiseComponent(name) && !seen.has(name)) {
      seen.add(name);
      components.push(name);
      if (components.length >= 6 && sourceFile) break;
    }
    cur = cur.return;
    steps += 1;
  }
  return { components: components.slice(0, 6), sourceFile };
};

const collapseWs = (value) => String(value || '').replace(/\s+/g, ' ').trim();

const getAccessibleName = (el) => {
  if (!el) return null;
  const ariaLabel = collapseWs(el.getAttribute && el.getAttribute('aria-label'));
  if (ariaLabel) return ariaLabel;
  const labelledBy = collapseWs(el.getAttribute && el.getAttribute('aria-labelledby'));
  if (labelledBy) {
    const parts = labelledBy.split(/\s+/).map((id) => {
      const ref = document.getElementById(id);
      return ref ? collapseWs(ref.innerText || ref.textContent) : '';
    }).filter(Boolean);
    if (parts.length) return parts.join(' ');
  }
  if (el.id) {
    try {
      const label = document.querySelector(`label[for="${CSS.escape(el.id)}"]`);
      const text = label ? collapseWs(label.innerText || label.textContent) : '';
      if (text) return text;
    } catch (_) {}
  }
  const alt = collapseWs(el.getAttribute && el.getAttribute('alt'));
  if (alt) return alt;
  const title = collapseWs(el.getAttribute && el.getAttribute('title'));
  if (title) return title;
  const placeholder = collapseWs(el.getAttribute && el.getAttribute('placeholder'));
  if (placeholder) return placeholder;
  const tag = (el.tagName || '').toLowerCase();
  if (tag === 'button' || tag === 'a' || tag === 'summary' || tag === 'option') {
    const text = collapseWs(el.innerText || el.textContent);
    if (text) return text.slice(0, 200);
  }
  return null;
};
"#;

/// Build the read-only JS script evaluated by CDP `Runtime.evaluate` for hover highlighting.
pub fn build_grab_hover_script(x: f64, y: f64) -> String {
    format!(
        r#"(() => {{
            const x = {x};
            const y = {y};
            const deepElementFromPoint = (x, y) => {{
                if (!Number.isFinite(x) || !Number.isFinite(y)) return null;
                let el = document.elementFromPoint(x, y);
                let depth = 0;
                while (el && el.shadowRoot && typeof el.shadowRoot.elementFromPoint === 'function' && depth < 32) {{
                    const inner = el.shadowRoot.elementFromPoint(x, y);
                    if (!inner || inner === el) break;
                    el = inner;
                    depth += 1;
                }}
                return el;
            }};
            const collapse = (value) => {{
                if (typeof value !== 'string') return '';
                return value.replace(/\s+/g, ' ').trim();
            }};
            const el = deepElementFromPoint(x, y);
            if (!el) {{
                return JSON.stringify({{ found: false }});
            }}
            const rect = el.getBoundingClientRect();
            const tagName = (el.tagName || '').toLowerCase();
            const role = collapse(el.getAttribute && el.getAttribute('role')) || null;
            return JSON.stringify({{
                found: true,
                rect: {{
                    x: rect.left,
                    y: rect.top,
                    width: rect.width,
                    height: rect.height,
                }},
                tag_name: tagName || null,
                role,
            }});
        }})()"#
    )
}

/// Build the read-only JS script evaluated by CDP `Runtime.evaluate` for full element grabbing.
pub fn build_grab_element_script(x: f64, y: f64) -> String {
    format!(
        r#"(() => {{
            const x = {x};
            const y = {y};
            {GRAB_COMMON_HELPERS_JS}
            const el = deepElementFromPoint(x, y);
            if (!el) {{
                return JSON.stringify({{ found: false }});
            }}
            const escapeCss = (ident) => {{
                if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {{
                    return CSS.escape(ident);
                }}
                return String(ident).replace(/[^a-zA-Z0-9_-]/g, (c) => '\\' + c);
            }};
            const buildSelector = (target) => {{
                const root = target.getRootNode ? target.getRootNode() : document;
                const isUnique = (sel) => {{
                    try {{ return root.querySelectorAll(sel).length === 1; }} catch (_) {{ return false; }}
                }};
                if (target.id) {{
                    const byId = '#' + escapeCss(target.id);
                    if (isUnique(byId)) return byId;
                }}
                const testId = target.getAttribute && target.getAttribute('data-testid');
                if (testId) {{
                    const byTestId = `[data-testid="${{escapeCss(testId)}}"]`;
                    if (isUnique(byTestId)) return byTestId;
                }}
                const segments = [];
                let cur = target;
                let depth = 0;
                while (cur && cur.nodeType === 1 && depth < 8) {{
                    const tag = (cur.tagName || '').toLowerCase();
                    if (!tag) break;
                    if (cur.id) {{
                        segments.unshift('#' + escapeCss(cur.id));
                        const candidate = segments.join(' > ');
                        if (isUnique(candidate)) return candidate;
                        break;
                    }}
                    let seg = tag;
                    const classes = Array.from(cur.classList || [])
                        .filter((c) => c && c.length <= 48 && !/^\d/.test(c))
                        .slice(0, 2);
                    if (classes.length) {{
                        seg += classes.map((c) => '.' + escapeCss(c)).join('');
                    }}
                    const parent = cur.parentElement;
                    if (parent) {{
                        const sameTag = Array.from(parent.children).filter((ch) => ch.tagName === cur.tagName);
                        if (sameTag.length > 1) {{
                            seg += `:nth-of-type(${{sameTag.indexOf(cur) + 1}})`;
                        }}
                    }}
                    segments.unshift(seg);
                    const candidate = segments.join(' > ');
                    if (isUnique(candidate)) return candidate;
                    cur = parent;
                    depth += 1;
                }}
                return segments.join(' > ');
            }};
            const buildElementPath = (target) => {{
                const parts = [];
                let cur = target;
                let depth = 0;
                while (cur && depth < 14) {{
                    if (cur.nodeType === 1) {{
                        const tag = (cur.tagName || '').toLowerCase();
                        let label = tag;
                        if (cur.id) {{
                            label += '#' + cur.id;
                        }} else if (cur.classList && cur.classList.length > 0) {{
                            label += '.' + Array.from(cur.classList).slice(0, 2).join('.');
                        }}
                        parts.unshift(label);
                        if (cur.parentElement) {{
                            cur = cur.parentElement;
                        }} else {{
                            const root = cur.getRootNode && cur.getRootNode();
                            if (root && root.host) {{
                                parts.unshift('>>>');
                                cur = root.host;
                            }} else {{
                                break;
                            }}
                        }}
                    }} else {{
                        break;
                    }}
                    depth += 1;
                }}
                return parts.join(' > ').replace(/ > >>> > /g, ' >>> ');
            }};
            const SAFE_ATTRS = new Set([
                'id', 'class', 'role', 'type', 'name', 'href', 'src', 'alt', 'title',
                'placeholder', 'aria-label', 'aria-labelledby', 'aria-describedby',
                'aria-expanded', 'aria-selected', 'aria-disabled', 'aria-checked',
                'aria-current', 'aria-controls', 'data-testid', 'data-state',
                'data-slot', 'disabled', 'checked', 'selected', 'readonly', 'required',
                'target', 'rel', 'for', 'colspan', 'rowspan'
            ]);
            const sanitizeNodeHtml = (node, depth) => {{
                if (!node) return '';
                if (node.nodeType === 3) {{
                    return collapseWs(node.textContent || '');
                }}
                if (node.nodeType !== 1) return '';
                const tag = (node.tagName || '').toLowerCase();
                if (tag === 'script' || tag === 'style' || tag === 'noscript') return '';
                const attrs = [];
                for (const attr of Array.from(node.attributes || [])) {{
                    const name = (attr.name || '').toLowerCase();
                    if (!SAFE_ATTRS.has(name)) continue;
                    const val = String(attr.value || '').replace(/"/g, '&quot;');
                    attrs.push(`${{name}}="${{val}}"`);
                }}
                const open = attrs.length ? `<${{tag}} ${{attrs.join(' ')}}>` : `<${{tag}}>`;
                if (tag === 'input' || tag === 'img' || tag === 'br' || tag === 'hr' || tag === 'meta' || tag === 'link') {{
                    return open;
                }}
                if (depth >= 3) {{
                    const text = collapseWs(node.textContent || '').slice(0, 120);
                    return `${{open}}${{text}}</${{tag}}>`;
                }}
                const children = [];
                let total = 0;
                for (const child of Array.from(node.childNodes || [])) {{
                    const part = sanitizeNodeHtml(child, depth + 1);
                    if (!part) continue;
                    children.push(part);
                    total += part.length;
                    if (total > 3800) break;
                }}
                return `${{open}}${{children.join('')}}</${{tag}}>`;
            }};
            const rect = el.getBoundingClientRect();
            const tagName = (el.tagName || '').toLowerCase();
            const role = collapseWs(el.getAttribute && el.getAttribute('role')) || null;
            const accessibleName = getAccessibleName(el);
            const isSecretInput = tagName === 'input' && (el.type || '').toLowerCase() === 'password';
            const textSnippet = isSecretInput ? '' : collapseWs(el.innerText || el.textContent || '').slice(0, 260);
            const htmlSnippet = sanitizeNodeHtml(el, 0).slice(0, 4200);
            const cssClasses = Array.from(el.classList || []).slice(0, 32);
            const react = extractReactMeta(el);
            const computed = window.getComputedStyle ? window.getComputedStyle(el) : null;
            const styleKeys = [
                'display', 'position', 'width', 'height', 'padding', 'margin',
                'fontSize', 'fontWeight', 'color', 'backgroundColor', 'borderRadius',
                'border', 'gap', 'flexDirection', 'zIndex', 'opacity'
            ];
            const computedStyles = {{}};
            if (computed) {{
                for (const key of styleKeys) {{
                    const val = computed[key];
                    if (typeof val === 'string' && val.trim()) {{
                        computedStyles[key] = val.trim();
                    }}
                }}
            }}
            const nearbyParts = [];
            const prevText = el.previousElementSibling ? collapseWs(el.previousElementSibling.innerText || el.previousElementSibling.textContent) : '';
            const nextText = el.nextElementSibling ? collapseWs(el.nextElementSibling.innerText || el.nextElementSibling.textContent) : '';
            const parentText = el.parentElement ? collapseWs(el.parentElement.innerText || el.parentElement.textContent) : '';
            if (prevText) nearbyParts.push(prevText.slice(0, 160));
            if (nextText) nearbyParts.push(nextText.slice(0, 160));
            if (!nearbyParts.length && parentText) nearbyParts.push(parentText.slice(0, 400));
            const nearbyText = nearbyParts.join(' | ').slice(0, 450);
            return JSON.stringify({{
                found: true,
                payload: {{
                    url: location.href,
                    title: document.title || '',
                    tag_name: tagName,
                    selector: buildSelector(el),
                    element_path: buildElementPath(el),
                    role,
                    accessible_name: accessibleName,
                    text_snippet: textSnippet,
                    html_snippet: htmlSnippet,
                    css_classes: cssClasses,
                    react_components: react.components,
                    source_file: react.sourceFile,
                    computed_styles: computedStyles,
                    nearby_text: nearbyText,
                    rect: {{
                        x: rect.left,
                        y: rect.top,
                        width: rect.width,
                        height: rect.height,
                    }},
                    screenshot_blob_sha256: null,
                    captured_at: 0,
                }},
                clip: {{
                    x: Math.max(0, rect.left + (window.scrollX || 0)),
                    y: Math.max(0, rect.top + (window.scrollY || 0)),
                    width: rect.width,
                    height: rect.height,
                }},
            }});
        }})()"#
    )
}

/// Parse the serialized JSON returned by [`build_grab_hover_script`].
pub fn parse_grab_hover_result(raw: &str) -> BrowserResult<BrowserGrabHoverResponse> {
    let parsed: BrowserGrabHoverResponse = serde_json::from_str(raw).map_err(|error| {
        BrowserError::Cdp(format!("grab hover script returned invalid JSON: {error}"))
    })?;
    Ok(clamp_and_redact_grab_hover(parsed))
}

/// Parse the serialized JSON returned by [`build_grab_element_script`].
pub fn parse_grab_element_result(
    raw: &str,
    fallback_url: &str,
    fallback_title: &str,
) -> BrowserResult<(BrowserGrabPayload, Option<GrabElementClip>)> {
    let value: Value = serde_json::from_str(raw).map_err(|error| {
        BrowserError::Cdp(format!(
            "grab element script returned invalid JSON: {error}"
        ))
    })?;
    if !value.get("found").and_then(Value::as_bool).unwrap_or(false) {
        return Err(BrowserError::NotFound(
            "no element found at the requested coordinates".to_owned(),
        ));
    }
    let payload_value = value
        .get("payload")
        .cloned()
        .ok_or_else(|| BrowserError::Cdp("grab element script omitted payload".to_owned()))?;
    let mut payload: BrowserGrabPayload =
        serde_json::from_value(payload_value).map_err(|error| {
            BrowserError::Cdp(format!("grab element payload failed to decode: {error}"))
        })?;
    if payload.url.is_empty() {
        payload.url = fallback_url.to_owned();
    }
    if payload.title.is_empty() {
        payload.title = fallback_title.to_owned();
    }
    if payload.captured_at <= 0 {
        payload.captured_at = braid_core::now_ms();
    }
    let clip = value.get("clip").and_then(|clip_val| {
        let x = clip_val.get("x").and_then(Value::as_f64)?;
        let y = clip_val.get("y").and_then(Value::as_f64)?;
        let width = clip_val.get("width").and_then(Value::as_f64)?;
        let height = clip_val.get("height").and_then(Value::as_f64)?;
        if x.is_finite()
            && y.is_finite()
            && width.is_finite()
            && height.is_finite()
            && width > 0.0
            && height > 0.0
        {
            Some(GrabElementClip {
                x: x.max(0.0),
                y: y.max(0.0),
                width: width.clamp(1.0, 4096.0),
                height: height.clamp(1.0, 4096.0),
            })
        } else {
            None
        }
    });
    Ok((clamp_and_redact_grab_payload(payload), clip))
}

fn sanitize_rect(rect: BrowserGrabRect) -> BrowserGrabRect {
    BrowserGrabRect {
        x: if rect.x.is_finite() { rect.x } else { 0.0 },
        y: if rect.y.is_finite() { rect.y } else { 0.0 },
        width: if rect.width.is_finite() && rect.width > 0.0 {
            rect.width
        } else {
            0.0
        },
        height: if rect.height.is_finite() && rect.height > 0.0 {
            rect.height
        } else {
            0.0
        },
    }
}

fn sanitize_optional_text(value: Option<String>, max_bytes: usize) -> Option<String> {
    let text = value?;
    let cleaned = truncate_utf8_bytes(&redact_sensitive_text(text.trim()), max_bytes);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn is_filtered_react_component(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || matches!(
            trimmed,
            "Provider"
                | "Consumer"
                | "Fragment"
                | "Route"
                | "ContextProvider"
                | "ContextConsumer"
                | "React.Fragment"
        )
        || trimmed.ends_with(".Provider")
        || trimmed.ends_with(".Consumer")
}

/// Host-side redaction and size clamping for hover inspection responses.
pub fn clamp_and_redact_grab_hover(raw: BrowserGrabHoverResponse) -> BrowserGrabHoverResponse {
    if !raw.found {
        return BrowserGrabHoverResponse {
            found: false,
            ..BrowserGrabHoverResponse::default()
        };
    }
    let component_name = raw
        .component_name
        .filter(|name| !is_filtered_react_component(name))
        .and_then(|name| sanitize_optional_text(Some(name), MAX_CLASS_OR_COMPONENT_BYTES));
    BrowserGrabHoverResponse {
        found: true,
        rect: raw.rect.map(sanitize_rect),
        tag_name: sanitize_optional_text(
            raw.tag_name.map(|tag| tag.to_ascii_lowercase()),
            MAX_TAG_OR_ROLE_BYTES,
        ),
        role: sanitize_optional_text(raw.role, MAX_TAG_OR_ROLE_BYTES),
        label: sanitize_optional_text(raw.label, MAX_LABEL_BYTES),
        component_name,
        source_file: sanitize_optional_text(raw.source_file, MAX_SOURCE_FILE_BYTES),
    }
}

/// Host-side secondary budget clamping and secret redaction for an untrusted Element Grab payload.
///
/// Enforces UTF-8 safe byte caps (`text_snippet <= 200`, `html_snippet <= 4096`, `selector <= 700`,
/// `element_path <= 900`, `nearby_text <= 400`, `css_classes <= 24`, `react_components <= 6`),
/// scrubs URLs with [`redact_url`], and redacts credentials (`access_token`, `api_key`, `secret`,
/// `password`, `csrf`, `Bearer `, `sk-`).
pub fn clamp_and_redact_grab_payload(raw: BrowserGrabPayload) -> BrowserGrabPayload {
    let url = truncate_utf8_bytes(&redact_url(&raw.url), MAX_URL_BYTES);
    let title = truncate_utf8_bytes(&redact_sensitive_text(&raw.title), MAX_TITLE_BYTES);
    let tag_name = truncate_utf8_bytes(
        &raw.tag_name.trim().to_ascii_lowercase(),
        MAX_TAG_OR_ROLE_BYTES,
    );
    let selector = truncate_utf8_bytes(&redact_sensitive_text(&raw.selector), MAX_SELECTOR_BYTES);
    let element_path = truncate_utf8_bytes(
        &redact_sensitive_text(&raw.element_path),
        MAX_ELEMENT_PATH_BYTES,
    );
    let role = sanitize_optional_text(raw.role, MAX_TAG_OR_ROLE_BYTES);
    let accessible_name = sanitize_optional_text(raw.accessible_name, MAX_LABEL_BYTES);
    let text_snippet = truncate_utf8_bytes(
        &redact_sensitive_text(&raw.text_snippet),
        MAX_TEXT_SNIPPET_BYTES,
    );
    let html_snippet = truncate_utf8_bytes(
        &redact_sensitive_text(&raw.html_snippet),
        MAX_HTML_SNIPPET_BYTES,
    );
    let css_classes = raw
        .css_classes
        .into_iter()
        .map(|cls| {
            truncate_utf8_bytes(
                &redact_sensitive_text(cls.trim()),
                MAX_CLASS_OR_COMPONENT_BYTES,
            )
        })
        .filter(|cls| !cls.is_empty())
        .take(MAX_CSS_CLASSES)
        .collect();

    let mut react_components = Vec::new();
    for component in raw.react_components {
        let trimmed = component.trim();
        if is_filtered_react_component(trimmed) {
            continue;
        }
        let cleaned = truncate_utf8_bytes(
            &redact_sensitive_text(trimmed),
            MAX_CLASS_OR_COMPONENT_BYTES,
        );
        if !cleaned.is_empty() && !react_components.contains(&cleaned) {
            react_components.push(cleaned);
            if react_components.len() >= MAX_REACT_COMPONENTS {
                break;
            }
        }
    }

    let source_file = sanitize_optional_text(raw.source_file, MAX_SOURCE_FILE_BYTES);

    let mut computed_styles = BTreeMap::new();
    for (key, value) in raw.computed_styles {
        if ALLOWED_COMPUTED_STYLE_KEYS.contains(&key.as_str()) {
            let cleaned =
                truncate_utf8_bytes(&redact_sensitive_text(value.trim()), MAX_STYLE_VALUE_BYTES);
            if !cleaned.is_empty() {
                computed_styles.insert(key, cleaned);
            }
        }
    }

    let nearby_text = truncate_utf8_bytes(
        &redact_sensitive_text(&raw.nearby_text),
        MAX_NEARBY_TEXT_BYTES,
    );
    let rect = sanitize_rect(raw.rect);
    let screenshot_blob_sha256 = raw
        .screenshot_blob_sha256
        .map(|sha| sha.trim().to_owned())
        .filter(|sha| !sha.is_empty());

    BrowserGrabPayload {
        url,
        title,
        tag_name,
        selector,
        element_path,
        role,
        accessible_name,
        text_snippet,
        html_snippet,
        css_classes,
        react_components,
        source_file,
        computed_styles,
        nearby_text,
        rect,
        screenshot_blob_sha256,
        captured_at: raw.captured_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::REDACTED_PLACEHOLDER;

    fn sample_payload() -> BrowserGrabPayload {
        BrowserGrabPayload {
            url: "https://app.example.com/dashboard".to_owned(),
            title: "Dashboard".to_owned(),
            tag_name: "BUTTON".to_owned(),
            selector: "#save".to_owned(),
            element_path: "main > button#save".to_owned(),
            role: Some("button".to_owned()),
            accessible_name: Some("Save".to_owned()),
            text_snippet: "Save".to_owned(),
            html_snippet: "<button id=\"save\">Save</button>".to_owned(),
            css_classes: vec!["btn".to_owned()],
            react_components: vec!["SaveButton".to_owned()],
            source_file: Some("src/SaveButton.tsx:18".to_owned()),
            computed_styles: BTreeMap::from([("display".to_owned(), "inline-flex".to_owned())]),
            nearby_text: "Cancel | Save".to_owned(),
            rect: BrowserGrabRect {
                x: 10.0,
                y: 20.0,
                width: 100.0,
                height: 36.0,
            },
            screenshot_blob_sha256: None,
            captured_at: 1_700_000_000_000,
        }
    }

    #[test]
    fn clamp_enforces_byte_and_count_budgets_on_utf8_boundaries() {
        // 3-byte Chinese characters and 4-byte emoji force non-trivial UTF-8 boundary clamping.
        let mut raw = sample_payload();
        raw.text_snippet = "汉".repeat(120); // 360 bytes > 200
        raw.html_snippet = format!("<div>{}</div>", "🚀".repeat(1200)); // > 4096 bytes
        raw.selector = format!("#{}", "选择器".repeat(120)); // > 700 bytes
        raw.element_path = "节点 > ".repeat(150); // > 900 bytes
        raw.nearby_text = "上下文".repeat(80); // 720 bytes > 400
        raw.css_classes = (0..40).map(|i| format!("cls-{i}")).collect();
        raw.react_components = vec![
            "Provider".to_owned(),
            "ThemeProvider.Provider".to_owned(),
            "Consumer".to_owned(),
            "Fragment".to_owned(),
            "Route".to_owned(),
            "CompA".to_owned(),
            "CompB".to_owned(),
            "CompA".to_owned(), // duplicate
            "CompC".to_owned(),
            "CompD".to_owned(),
            "CompE".to_owned(),
            "CompF".to_owned(),
            "CompG".to_owned(), // exceeds cap of 6
        ];
        raw.computed_styles
            .insert("backgroundImage".to_owned(), "url(secret)".to_owned());
        raw.computed_styles
            .insert("opacity".to_owned(), "0.9".to_owned());
        raw.rect = BrowserGrabRect {
            x: f64::NAN,
            y: f64::INFINITY,
            width: -10.0,
            height: 48.0,
        };

        let clamped = clamp_and_redact_grab_payload(raw);

        assert!(clamped.text_snippet.len() <= MAX_TEXT_SNIPPET_BYTES);
        assert_eq!(clamped.text_snippet.len() % 3, 0);
        assert!(clamped.html_snippet.len() <= MAX_HTML_SNIPPET_BYTES);
        assert!(
            clamped
                .html_snippet
                .is_char_boundary(clamped.html_snippet.len())
        );
        assert!(clamped.selector.len() <= MAX_SELECTOR_BYTES);
        assert!(clamped.element_path.len() <= MAX_ELEMENT_PATH_BYTES);
        assert!(clamped.nearby_text.len() <= MAX_NEARBY_TEXT_BYTES);
        assert_eq!(clamped.css_classes.len(), MAX_CSS_CLASSES);
        assert_eq!(
            clamped.react_components,
            vec!["CompA", "CompB", "CompC", "CompD", "CompE", "CompF"]
        );
        assert_eq!(clamped.tag_name, "button");
        assert!(!clamped.computed_styles.contains_key("backgroundImage"));
        assert_eq!(
            clamped.computed_styles.get("opacity").map(String::as_str),
            Some("0.9")
        );
        assert_eq!(
            clamped.rect,
            BrowserGrabRect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 48.0,
            }
        );
    }

    #[test]
    fn redact_scrubs_sensitive_patterns_table_driven() {
        let cases: &[(&str, &str, &str)] = &[
            (
                "access_token_query",
                "https://api.example.com/cb?access_token=topsecret123&ok=1",
                "topsecret123",
            ),
            (
                "api_key_json",
                r#"{"api_key": "live-key-998877", "safe": "ok"}"#,
                "live-key-998877",
            ),
            (
                "secret_assignment",
                "client_secret=mySuperSecretVal&env=prod",
                "mySuperSecretVal",
            ),
            (
                "password_html_attr",
                r#"<input data-password="hunter2-secret" name="pw">"#,
                "hunter2-secret",
            ),
            (
                "csrf_token_attr",
                r#"<meta name="csrf" csrf="csrf-val-xyz987">"#,
                "csrf-val-xyz987",
            ),
            (
                "bearer_header",
                "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig",
                "eyJhbGciOiJIUzI1NiJ9",
            ),
            (
                "openai_sk_token",
                "key is sk-proj-abc123456789xyz in text",
                "sk-proj-abc123456789xyz",
            ),
            (
                "api_key_with_sk_value_no_double_bracket",
                "api_key=sk-live-abcdef123456",
                "sk-live-abcdef123456",
            ),
        ];

        for &(name, input, forbidden) in cases {
            let mut raw = sample_payload();
            raw.url = format!(
                "https://example.com/app?access_token={forbidden}&tab=1#id_token={forbidden}"
            );
            raw.text_snippet = input.to_owned();
            raw.html_snippet = format!("<div title=\"{input}\">{input}</div>");
            raw.nearby_text = input.to_owned();

            let cleaned = clamp_and_redact_grab_payload(raw);

            assert!(
                !cleaned.url.contains(forbidden),
                "case `{name}` leaked secret in url: {}",
                cleaned.url
            );
            assert!(
                !cleaned.text_snippet.contains(forbidden),
                "case `{name}` leaked secret in text_snippet: {}",
                cleaned.text_snippet
            );
            assert!(
                cleaned.text_snippet.contains(REDACTED_PLACEHOLDER),
                "case `{name}` expected redaction marker in text_snippet: {}",
                cleaned.text_snippet
            );
            assert!(
                !cleaned.text_snippet.contains("]]"),
                "case `{name}` produced double closing bracket: {}",
                cleaned.text_snippet
            );
            assert!(
                !cleaned.html_snippet.contains(forbidden),
                "case `{name}` leaked secret in html_snippet: {}",
                cleaned.html_snippet
            );
            assert!(
                !cleaned.nearby_text.contains(forbidden),
                "case `{name}` leaked secret in nearby_text: {}",
                cleaned.nearby_text
            );
        }
    }

    #[test]
    fn scripts_include_shadow_dom_react_fiber_and_16_computed_styles() {
        let hover = build_grab_hover_script(120.5, 240.0);
        assert!(hover.contains("shadowRoot"));
        assert!(!hover.contains("__reactFiber$"));
        assert!(!hover.contains("__reactInternalInstance$"));
        assert!(!hover.contains("_debugSource"));

        let element = build_grab_element_script(120.5, 240.0);
        assert!(element.contains("shadowRoot"));
        assert!(element.contains("__reactFiber$"));
        for key in ALLOWED_COMPUTED_STYLE_KEYS {
            assert!(
                element.contains(key),
                "element grab script missing computed style `{key}`"
            );
        }
    }

    #[test]
    fn parse_grab_results_handle_found_and_not_found() {
        let empty = parse_grab_hover_result(r#"{"found":false}"#).unwrap();
        assert!(!empty.found);
        assert!(empty.rect.is_none());

        let hover = parse_grab_hover_result(
            r#"{"found":true,"rect":{"x":1,"y":2,"width":30,"height":40},"tag_name":"BUTTON","role":"button","label":"Bearer secret-tok","component_name":"Provider","source_file":"src/Btn.tsx:9"}"#,
        )
        .unwrap();
        assert!(hover.found);
        assert_eq!(hover.tag_name.as_deref(), Some("button"));
        assert_eq!(hover.component_name, None); // Provider filtered out
        assert!(!hover.label.as_deref().unwrap().contains("secret-tok"));

        let err =
            parse_grab_element_result(r#"{"found":false}"#, "https://a.test", "A").unwrap_err();
        assert!(matches!(err, BrowserError::NotFound(_)));

        let (payload, clip) = parse_grab_element_result(
            r##"{"found":true,"payload":{"url":"https://a.test?api_key=abc","title":"T","tag_name":"A","selector":"#x","element_path":"body > a#x","text_snippet":"Click","html_snippet":"<a id=\"x\">Click</a>","css_classes":["link"],"react_components":["NavLink"],"computed_styles":{"display":"inline","bogus":"1"},"nearby_text":"Home","rect":{"x":5,"y":6,"width":50,"height":20},"captured_at":123},"clip":{"x":5,"y":106,"width":50,"height":20}}"##,
            "https://fallback.test",
            "Fallback",
        )
        .unwrap();
        assert!(!payload.url.contains("abc"));
        assert_eq!(payload.tag_name, "a");
        assert_eq!(payload.computed_styles.len(), 1);
        assert_eq!(
            clip,
            Some(GrabElementClip {
                x: 5.0,
                y: 106.0,
                width: 50.0,
                height: 20.0,
            })
        );
    }
}
