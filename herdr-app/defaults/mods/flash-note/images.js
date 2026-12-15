// Image attachment helpers, shortcut formatting, and thumbnail renderers for Flash Note (闪念).

import { div, svg, image } from "gpui-kit";
import { h_flex } from "gpui-base";
import {
  run,
  checking,
  keys,
  window as appWindow,
  pasteClipboardAttachments,
  prepareAttachments,
  pickAttachments,
} from "herdr";
import { MAX_ENTRY_IMAGES, withAlpha } from "./model.js";

const IMAGE_ICON = "mods/flash-note/image.svg";

export function shortcutFor(action) {
  if (typeof keys !== "function" || !action) return "";
  const list = keys();
  if (!Array.isArray(list)) return "";
  const k = list.find((b) => b.section === "global" && b.action === action);
  if (!k?.keys?.trim()) return "";
  const mac = typeof appWindow === "function" && appWindow()?.platform === "macos";
  const names = mac
    ? { ctrl: "⌃", alt: "⌥", shift: "⇧", cmd: "⌘", fn: "fn" }
    : { ctrl: "Ctrl", alt: "Alt", shift: "Shift", cmd: "Super", fn: "Fn" };
  const alias = { secondary: mac ? "cmd" : "ctrl", super: "cmd", win: "cmd" };
  return k.keys
    .trim()
    .split(/\s+/)
    .map((stroke) => {
      const parts = stroke.split("-");
      let key = parts.pop();
      if (key === "") {
        key = "-";
        parts.pop();
      }
      const held = new Set(parts.map((m) => alias[m.toLowerCase()] ?? m.toLowerCase()));
      if (/^[A-Z]$/.test(key)) held.add("shift");
      const label = key.length === 1 ? key.toUpperCase() : key[0].toUpperCase() + key.slice(1).toLowerCase();
      return [...Object.keys(names).filter((m) => held.has(m)).map((m) => names[m]), label].join(mac ? "" : "+");
    })
    .join(" ");
}

export function withShortcut(text, action) {
  const sc = shortcutFor(action);
  return sc ? `${text} (${sc})` : text;
}

export function formatImageBytes(bytes) {
  const n = Number(bytes) || 0;
  if (n <= 0) return "";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

/**
 * Validates and appends prepared image attachment results into `entry.images`.
 * Returns `{ added, error }`. Non-image files are rejected with a clear message.
 */
export function appendImageAttachments(entry, results, tr) {
  if (!entry) return { added: 0, error: null };
  if (!Array.isArray(entry.images)) entry.images = [];
  const list = Array.isArray(results) ? results : [];
  let added = 0;
  let error = null;

  for (const item of list) {
    if (!item || typeof item !== "object") continue;
    if (item.error) {
      const displayPath = String(item.path || item.name || "");
      if (item.code === "unreadable" && displayPath) {
        error = tr(`Cannot read \`${displayPath}\`.`, `无法读取 \`${displayPath}\`。`);
      } else if (item.code === "too_large" && displayPath) {
        error = tr(`\`${displayPath}\` exceeds the 8 MiB limit.`, `\`${displayPath}\` 超过 8 MiB 大小限制。`);
      } else {
        error = String(item.error);
      }
      continue;
    }
    if (item.kind !== "image" || !item.path) {
      error = tr(
        "Flash Note currently accepts image files only (PNG/JPEG/WebP/GIF/SVG).",
        "闪念当前仅支持图片输入（PNG/JPEG/WebP/GIF/SVG）。",
      );
      continue;
    }
    if (entry.images.length >= MAX_ENTRY_IMAGES) {
      error = tr(`Up to ${MAX_ENTRY_IMAGES} images per flash note.`, `单条闪念最多附加 ${MAX_ENTRY_IMAGES} 张图片。`);
      break;
    }
    if (entry.images.some((img) => img.path === item.path)) continue;
    entry.images.push({
      kind: "image",
      path: String(item.path),
      preview: item.preview ? String(item.preview) : null,
      name: String(item.name || String(item.path).split(/[\\/]/).pop() || "image.png"),
      mimeType: String(item.mimeType || "image/png"),
      bytes: Number(item.bytes) || 0,
    });
    added += 1;
  }

  return { added, error: added > 0 ? null : error };
}

export function pasteImagesIntoEntry(entry, tr) {
  if (!entry || checking() || typeof pasteClipboardAttachments !== "function") {
    return { added: 0, error: null };
  }
  try {
    const res = pasteClipboardAttachments({ persistent: true });
    return appendImageAttachments(entry, res, tr);
  } catch (e) {
    return { added: 0, error: String(e?.message ?? e) };
  }
}

export function dropImagesIntoEntry(entry, paths, tr) {
  if (!entry || !Array.isArray(paths) || paths.length === 0 || checking() || typeof prepareAttachments !== "function") {
    return { added: 0, error: null };
  }
  const existing = Array.isArray(entry.images) ? entry.images.length : 0;
  const remaining = Math.max(0, MAX_ENTRY_IMAGES - existing);
  if (remaining === 0) {
    return {
      added: 0,
      error: tr(`Up to ${MAX_ENTRY_IMAGES} images per flash note.`, `单条闪念最多附加 ${MAX_ENTRY_IMAGES} 张图片。`),
    };
  }
  try {
    const res = prepareAttachments(paths.slice(0, remaining), { persistent: true });
    return appendImageAttachments(entry, res, tr);
  } catch (e) {
    return { added: 0, error: String(e?.message ?? e) };
  }
}

export function pickImagesIntoEntry(entry, cx, tr, onUpdate) {
  if (!entry || checking() || typeof pickAttachments !== "function") return;
  if (!cx?.spawn) return;
  cx.spawn(async (taskCx) => {
    try {
      const res = await pickAttachments({
        prompt: tr("Add Image", "选择图片"),
        multiple: true,
        files: true,
        directories: false,
        persistent: true,
      });
      const out = appendImageAttachments(entry, res, tr);
      onUpdate(out, taskCx);
    } catch (e) {
      onUpdate({ added: 0, error: String(e?.message ?? e) }, taskCx);
    }
  });
}

export function renderAddImageButton({ t, busy, onClick, tr }) {
  return h_flex()
    .id("fn-add-image")
    .h(22)
    .px(7)
    .gap(4)
    .flex_none()
    .items_center()
    .rounded(5)
    .bg(t.raised)
    .border_1()
    .border_color(t.border)
    .text_size(11)
    .font_medium()
    .text_color(busy ? t.dim : t.muted)
    .when(!busy, (el) =>
      el
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_click(onClick),
    )
    .tooltip(tr("Add images (also supports paste Ctrl+V or drag & drop)", "添加图片（也支持 Ctrl+V 粘贴或直接拖拽图片）"))
    .child(svg(IMAGE_ICON).size(11))
    .child(tr("Image", "图片"));
}

export function renderEntryAddImageButton({ t, idx, busy, stop, onClick, tr }) {
  return h_flex()
    .id(`fn-entry-add-image-${idx}`)
    .h(18)
    .px(5)
    .gap(3)
    .items_center()
    .rounded(4)
    .bg(t.raised)
    .text_size(10)
    .font_medium()
    .text_color(busy ? t.dim : t.muted)
    .when(!busy, (el) =>
      el
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_mouse_down("left", stop)
        .on_click(onClick),
    )
    .tooltip(tr("Attach images to this flash note (paste or drop also works)", "为此条闪念添加图片（也支持粘贴或拖拽）"))
    .child(svg(IMAGE_ICON).size(9.5))
    .child(tr("Image", "图片"));
}

export function renderSidebarImageBadge({ t, id, count, isFloating, sent, tr }) {
  if (!count || count <= 0) return null;
  return h_flex()
    .id(isFloating ? `fn-img-badge-float-${id}` : `fn-img-badge-${id}`)
    .flex_none()
    .px(4)
    .py(0.5)
    .gap(3)
    .items_center()
    .rounded(4)
    .bg(t.raised)
    .text_size(9.5)
    .text_color(sent ? t.dim : t.muted)
    .tooltip(tr(`${count} attached image(s)`, `附带 ${count} 张图片`))
    .child(svg(IMAGE_ICON).size(9.5))
    .child(String(count));
}

export function renderEntryImageStrip({ t, entry, entryIdx, stop, onRemove, tr }) {
  const images = Array.isArray(entry?.images) ? entry.images : [];
  if (images.length === 0) return null;
  return h_flex()
    .id(`fn-entry-images-${entryIdx}`)
    .w_full()
    .px(10)
    .pt(6)
    .pb(8)
    .gap(6)
    .flex_wrap()
    .items_center()
    .border_t(1)
    .border_color(withAlpha(t.border, "66") ?? t.border)
    .children(
      images.map((img, imgIdx) => {
        const sizeStr = formatImageBytes(img.bytes);
        const tip = `${img.name}${sizeStr ? ` (${sizeStr})` : ""}`;
        if (img.preview) {
          return div()
            .id(`fn-entry-img-${entryIdx}-${imgIdx}`)
            .relative()
            .h(52)
            .min_w(52)
            .max_w(148)
            .rounded(7)
            .overflow_hidden()
            .border_1()
            .border_color(t.border)
            .bg(t.raised)
            .cursor_pointer()
            .tooltip(tip)
            .on_mouse_down("left", stop)
            .on_click((_e, cx) => {
              cx.stop_propagation();
              if (img.path) run("files.open", { path: img.path });
            })
            .child(image(img.preview).h(52))
            .child(
              div()
                .id(`fn-entry-img-rm-${entryIdx}-${imgIdx}`)
                .absolute()
                .top(2)
                .right(2)
                .size(16)
                .rounded(999)
                .bg(withAlpha(t.popover ?? t.background, "dd"))
                .border_1()
                .border_color(t.border)
                .flex()
                .items_center()
                .justify_center()
                .text_size(10.5)
                .text_color(t.foreground)
                .cursor_pointer()
                .hover((s) => s.bg(t.blocked ?? "#ef4444").text_color("#ffffff"))
                .tooltip(tr("Remove image", "移除图片"))
                .on_mouse_down("left", stop)
                .on_click((_e, cx) => {
                  cx.stop_propagation();
                  onRemove(imgIdx, cx);
                })
                .child("×"),
            );
        }
        return h_flex()
          .id(`fn-entry-img-${entryIdx}-${imgIdx}`)
          .h(26)
          .max_w(210)
          .pl(7)
          .pr(4)
          .gap(5)
          .items_center()
          .rounded(6)
          .border_1()
          .border_color(t.border)
          .bg(t.raised)
          .cursor_pointer()
          .tooltip(tip)
          .on_mouse_down("left", stop)
          .on_click((_e, cx) => {
            cx.stop_propagation();
            if (img.path) run("files.open", { path: img.path });
          })
          .child(svg(IMAGE_ICON).size(11).flex_none().text_color(t.accent ?? t.muted))
          .child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.foreground).child(img.name))
          .child(
            div()
              .id(`fn-entry-img-rm-${entryIdx}-${imgIdx}`)
              .size(16)
              .flex_none()
              .flex()
              .items_center()
              .justify_center()
              .rounded(4)
              .text_size(11)
              .text_color(t.muted)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .tooltip(tr("Remove image", "移除图片"))
              .on_mouse_down("left", stop)
              .on_click((_e, cx) => {
                cx.stop_propagation();
                onRemove(imgIdx, cx);
              })
              .child("×"),
          );
      }),
    );
}
