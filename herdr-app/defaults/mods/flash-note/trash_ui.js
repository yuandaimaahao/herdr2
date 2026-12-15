// Recycle bin popup renderer for Flash Note (闪念).

import { div, svg } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { closeOverlay, notify, props, shared, setShared } from "herdr";
import {
  FLASH_NOTES_KEY,
  FLASH_NOTES_TRASH_KEY,
  noteImageCount,
  restoreNoteFromTrash,
  purgeTrashedNote,
  emptyNotesTrash,
  notePreview,
  noteDisplayTitle,
  noteEntryStats,
  formatTrashAge,
} from "./model.js";

const AMBER = "#f59e0b";

export function renderTrashMenuView({ t, list, handle, stop, tr }) {
  const now = Date.now();
  const overlay = props()?.overlay;
  const accent = t.accent ?? "#3b82f6";
  const menuH = list.length === 0 ? 132 : Math.min(340, 52 + list.length * 56);

  return v_flex()
    .id("fn-trash-menu")
    .when(Boolean(handle), (el) => el.track_focus(handle))
    .w_full()
    .h(menuH)
    .min_h(0)
    .p(6)
    .gap(6)
    .bg(t.popover ?? t.background)
    .text_size(12.5)
    .on_key_down((e) => {
      if (e?.key === "escape" && overlay) closeOverlay(overlay);
    })
    .child(
      h_flex()
        .px(6)
        .pt(2)
        .pb(4)
        .flex_none()
        .items_center()
        .justify_between()
        .border_b(1)
        .border_color(t.border)
        .child(
          h_flex()
            .gap(6)
            .items_center()
            .child(svg("mods/workspace-chrome/archive.svg").size(14).flex_none().text_color(t.muted))
            .child(div().font_semibold().text_color(t.foreground).child(tr(`Flash Notes Bin (${list.length})`, `闪念回收站 (${list.length})`))),
        )
        .when(list.length > 0, (el) =>
          el.child(
            div()
              .id("fn-trash-empty")
              .px(7)
              .py(3)
              .rounded(5)
              .text_size(11)
              .text_color(t.dim)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.blocked ?? t.foreground))
              .on_mouse_down("left", stop)
              .on_click((_e, cx) => {
                cx.stop_propagation();
                setShared(FLASH_NOTES_TRASH_KEY, emptyNotesTrash());
                notify({
                  title: tr("Recycle bin emptied", "已清空闪念回收站"),
                  body: "",
                  level: "info",
                });
                cx?.notify?.();
              })
              .child(tr("Empty", "清空")),
          ),
        ),
    )
    .when(list.length === 0, (el) =>
      el.child(
        v_flex()
          .flex_1()
          .items_center()
          .justify_center()
          .px(16)
          .child(
            div()
              .text_size(12)
              .text_color(t.dim)
              .whitespace_normal()
              .child(tr("Recycle bin is empty. Deleted flash notes can be restored here.", "回收站为空，删除的闪念可在这里恢复。")),
          ),
      ),
    )
    .when(list.length > 0, (el) =>
      el.child(
        v_flex()
          .id("fn-trash-list")
          .flex_1()
          .min_h(0)
          .gap(4)
          .overflow_y_scrollbar()
          .children(
            list.map((it) => {
              const displayTitle = noteDisplayTitle(it, 44);
              const stats = noteEntryStats(it);
              const imgCount = noteImageCount(it);
              const bodySnippet = it.title ? notePreview(it.entries?.[0]?.text ?? it.text, 36) : "";
              const age = it.trashedAt ? formatTrashAge(it.trashedAt, now) : "";
              const meta = [
                stats.isGroup ? tr(`${stats.total} ideas`, `${stats.total} 条闪念`) : "",
                imgCount > 0 ? tr(`${imgCount} image(s)`, `${imgCount} 张图片`) : "",
                bodySnippet && bodySnippet !== displayTitle ? bodySnippet : "",
                it.sentTo ? tr(`Sent → ${it.sentTo}`, `已发 → ${it.sentTo}`) : "",
                age ? tr(`Deleted ${age} ago`, `${age} 前删除`) : "",
              ].filter(Boolean).join(" · ");

              return h_flex()
                .id(`fn-trash-row-${it.id}`)
                .min_h(48)
                .px(8)
                .py(5)
                .gap(8)
                .flex_none()
                .rounded(7)
                .items_center()
                .bg(t.raised)
                .border_1()
                .border_color(t.border)
                .child(
                  div()
                    .size(6)
                    .flex_none()
                    .rounded(3)
                    .bg(it.sentTo ? (t.done ?? t.dim) : AMBER),
                )
                .child(
                  v_flex()
                    .flex_1()
                    .min_w(0)
                    .gap(2)
                    .child(div().truncate().text_size(12).font_medium().text_color(t.foreground).child(displayTitle))
                    .when(Boolean(meta), (e2) =>
                      e2.child(div().truncate().text_size(10.5).text_color(t.dim).child(meta)),
                    ),
                )
                .child(
                  h_flex()
                    .gap(4)
                    .flex_none()
                    .items_center()
                    .child(
                      div()
                        .id(`fn-trash-restore-${it.id}`)
                        .px(8)
                        .h(22)
                        .flex()
                        .items_center()
                        .rounded(5)
                        .bg(t.selected ?? t.hover)
                        .border_1()
                        .border_color(accent)
                        .text_size(11)
                        .font_medium()
                        .text_color(t.foreground)
                        .cursor_pointer()
                        .hover((s) => s.bg(t.hover))
                        .on_mouse_down("left", stop)
                        .on_click((_e, cx) => {
                          cx.stop_propagation();
                          const res = restoreNoteFromTrash(
                            shared(FLASH_NOTES_KEY),
                            shared(FLASH_NOTES_TRASH_KEY),
                            it.id,
                            Date.now(),
                          );
                          if (res.note) {
                            setShared(FLASH_NOTES_KEY, res.list);
                            setShared(FLASH_NOTES_TRASH_KEY, res.trash);
                            notify({
                              title: tr("Flash note restored", "已恢复闪念"),
                              body: noteDisplayTitle(res.note, 56),
                              level: "info",
                            });
                          }
                          if (res.trash.length === 0 && overlay) closeOverlay(overlay);
                          else cx?.notify?.();
                        })
                        .child(tr("Restore", "恢复")),
                    )
                    .child(
                      div()
                        .id(`fn-trash-purge-${it.id}`)
                        .size(22)
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(5)
                        .text_color(t.dim)
                        .cursor_pointer()
                        .hover((s) => s.bg(t.hover).text_color(t.blocked ?? "#ef4444"))
                        .tooltip(tr("Delete permanently", "彻底删除"))
                        .on_mouse_down("left", stop)
                        .on_click((_e, cx) => {
                          cx.stop_propagation();
                          const nextTrash = purgeTrashedNote(shared(FLASH_NOTES_TRASH_KEY), it.id);
                          setShared(FLASH_NOTES_TRASH_KEY, nextTrash);
                          cx?.notify?.();
                        })
                        .child(svg("mods/workspace-chrome/x.svg").size(12)),
                    ),
                );
            }),
          ),
      ),
    );
}
