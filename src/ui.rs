//! Rendering.

use ratatui::layout::{Alignment, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui::Frame;
use ratatui_image::Image;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use std::sync::atomic::Ordering;

use crate::app::{protocol_name, Action, App, Dialog, PreviewContent, Thumb};
use crate::entry::{Entry, Sort};
use crate::fsops;

/// Interface colors of the active theme.
struct Palette {
    accent: Color,
    accent_text: Color,
    marked: Color,
    error: Color,
    success: Color,
    dim: Color,
    button: Color,
    button_text: Color,
}

fn pal() -> Palette {
    let ui = &crate::theme::get().ui;
    Palette {
        accent: ui.accent.0,
        accent_text: ui.accent_text.0,
        marked: ui.marked.0,
        error: ui.error.0,
        success: ui.success.0,
        dim: ui.dim.0,
        button: ui.button.0,
        button_text: ui.button_text.0,
    }
}

fn intersects(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

/// Wraps a name into at most `lines` lines of `width` columns, ending in "…" if it doesn't fit.
fn wrap_name(name: &str, width: usize, lines: usize) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut out = Vec::new();
    let mut start = 0;
    while start < chars.len() && out.len() < lines {
        // How many characters fit on this line.
        let (mut end, mut w) = (start, 0);
        while end < chars.len() && w + chars[end].width().unwrap_or(0) <= width {
            w += chars[end].width().unwrap_or(0);
            end += 1;
        }
        if end == start {
            break; // not even one character fits
        }
        if end < chars.len() {
            if out.len() + 1 == lines {
                // Out of room: replace the tail with an ellipsis.
                let mut last: String = chars[start..end].iter().collect();
                while last.width() + 1 > width {
                    last.pop();
                }
                last.push('…');
                out.push(last);
                return out;
            }
            // Don't split the extension ("coin.gi" / "f"): break before the dot.
            if let Some(dot) = chars.iter().rposition(|c| *c == '.') {
                if dot > start && dot < end && chars.len() - dot <= width {
                    end = dot;
                }
            }
        }
        out.push(chars[start..end].iter().collect());
        start = end;
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

fn truncate(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        if out.width() + ch.width().unwrap_or(0) + 1 > width {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    app.hits.cells.clear();
    app.hits.crumbs.clear();
    app.hits.buttons.clear();
    app.hits.dialog_buttons.clear();
    app.hits.dialog_items.clear();
    app.hits.preview = None;
    app.hits.headers.clear();
    if area.height < 6 || area.width < 20 {
        f.render_widget(Paragraph::new("Window too small"), area);
        return;
    }
    let top = Rect::new(area.x, area.y, area.width, 1);
    // The toolbar wraps onto extra rows in narrow windows.
    let remote = crate::remote::is_remote(&app.cwd);
    let bar_h = toolbar_layout(area.width, remote)
        .last()
        .map_or(1, |p| p.1 + 1)
        .min(area.height.saturating_sub(4) / 2)
        .max(1);
    let grid = Rect::new(area.x, area.y + 1, area.width, area.height - 2 - bar_h);
    let info = Rect::new(area.x, area.bottom() - 1 - bar_h, area.width, 1);
    let bar = Rect::new(area.x, area.bottom() - bar_h, area.width, bar_h);

    let dialog_area = app.dialog.as_ref().map(|d| dialog_rect(d, area));

    draw_breadcrumb(f, app, top);
    if app.preview_on {
        draw_preview(f, app, grid, dialog_area);
    } else if app.list_view {
        draw_list(f, app, grid, dialog_area);
    } else {
        draw_grid(f, app, grid, dialog_area);
    }
    draw_info(f, app, info);
    draw_toolbar(f, app, bar);
    if let Some(rect) = dialog_area {
        draw_dialog(f, app, rect);
    }
}

fn draw_breadcrumb(f: &mut Frame, app: &mut App, area: Rect) {
    let right = if app.dir_writable {
        String::new()
    } else {
        " read-only ".to_string()
    };
    let right_w = right.width() as u16;
    let avail = area.width.saturating_sub(right_w + 1) as usize;

    let gvfs = crate::remote::root().filter(|_| crate::remote::is_remote(&app.cwd));
    // Segments from root to leaf; if they don't fit, they are dropped from the left.
    let mut segs: Vec<(String, std::path::PathBuf)> = app
        .cwd
        .ancestors()
        // Inside a network location the path starts at the connection, shown
        // as an address, instead of at the local mount point.
        .filter(|p| gvfs.as_ref().is_none_or(|g| p.starts_with(g) && p != g))
        .map(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "/".into());
            let label = if gvfs.is_some() && p.parent() == gvfs.as_deref() {
                crate::remote::pretty_mount(&name)
            } else {
                name
            };
            (label, p.to_path_buf())
        })
        .collect();
    segs.reverse();
    const SEP: &str = " › ";
    let total = |s: &[(String, std::path::PathBuf)]| {
        s.iter().map(|(l, _)| l.width()).sum::<usize>() + SEP.width() * s.len().saturating_sub(1) + 1
    };
    let mut clipped = false;
    while segs.len() > 1 && total(&segs) + if clipped { 2 } else { 0 } > avail {
        segs.remove(0);
        clipped = true;
    }

    let mut spans = vec![Span::raw(" ")];
    let mut x = area.x + 1;
    if clipped {
        spans.push(Span::styled("… ", Style::new().fg(pal().dim)));
        x += 2;
    }
    let last = segs.len() - 1;
    for (i, (label, path)) in segs.into_iter().enumerate() {
        let w = label.width() as u16;
        if x + w > area.right() {
            break;
        }
        let style = if app.drop_target() == Some(path.as_path()) {
            Style::new().fg(pal().accent_text).bg(pal().success)
        } else if i == last {
            Style::new().fg(pal().accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().add_modifier(Modifier::UNDERLINED)
        };
        app.hits.crumbs.push((Rect::new(x, area.y, w, 1), path));
        spans.push(Span::styled(label, style));
        x += w;
        if i != last {
            spans.push(Span::styled(SEP, Style::new().fg(pal().dim)));
            x += SEP.width() as u16;
        }
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    if right_w > 0 && right_w < area.width {
        let r = Rect::new(area.right() - right_w, area.y, right_w, 1);
        f.render_widget(
            Paragraph::new(right).style(Style::new().fg(pal().accent_text).bg(pal().error)),
            r,
        );
    }
}

fn type_label(e: &Entry) -> (String, Style) {
    if !e.readable {
        return ("no access".into(), Style::new().fg(pal().error));
    }
    let base = if e.is_dir { "folder" } else { e.mime.as_str() };
    let text = if e.is_symlink {
        format!("→ {base}")
    } else {
        base.to_string()
    };
    (text, Style::new().fg(pal().dim))
}

fn draw_grid(f: &mut Frame, app: &mut App, area: Rect, dialog: Option<Rect>) {
    let (cw, ch) = app.cell_size();
    let (iw, ih) = app.image_box();
    let tw = cw - 2; // usable text width
    let cols = (area.width / cw).max(1) as usize;
    let vis_rows = (area.height / ch).max(1) as usize;
    let old_cols = app.hits.grid_cols;
    app.hits.grid_cols = cols;
    app.hits.visible_rows = vis_rows;
    if old_cols != cols {
        app.ensure_visible();
    }
    let total_rows = app.entries.len().div_ceil(cols);
    app.scroll_row = app.scroll_row.min(total_rows.saturating_sub(vis_rows));

    if app.entries.is_empty() {
        let msg = Paragraph::new("(empty folder)")
            .style(Style::new().fg(pal().dim))
            .alignment(Alignment::Center);
        f.render_widget(msg, Rect::new(area.x, area.y + area.height / 2, area.width, 1));
        return;
    }

    let start = app.scroll_row * cols;
    let end = (start + vis_rows * cols).min(app.entries.len());
    app.request_thumbs(start..end);

    let x0 = area.x + (area.width.saturating_sub(cols as u16 * cw)) / 2;
    let cut: Option<&Vec<std::path::PathBuf>> = app
        .clipboard
        .as_ref()
        .filter(|c| c.cut)
        .map(|c| &c.paths);

    for idx in start..end {
        let e = &app.entries[idx];
        let (col, row) = ((idx - start) % cols, (idx - start) / cols);
        let cell = Rect::new(x0 + col as u16 * cw, area.y + row as u16 * ch, cw, ch)
            .intersection(area);
        if cell.width < cw || cell.height < ch {
            continue; // doesn't fit entirely (very small window)
        }
        app.hits.cells.push((cell, idx));

        let is_cursor = idx == app.cursor;
        let is_marked = app.marked.contains(&e.path);
        let is_cut = cut.is_some_and(|c| c.contains(&e.path));
        // The cursor frame comes from the theme (possibly none); a marked
        // item that isn't under the cursor always gets a light frame.
        let is_drop = app.drop_target() == Some(e.path.as_path());
        let frame = if is_drop {
            Some(BorderType::Double)
        } else if is_cursor {
            crate::theme::get().ui.cursor_border.border_type()
        } else if is_marked {
            Some(BorderType::Rounded)
        } else {
            None
        };
        if let Some(border) = frame {
            let color = if is_drop {
                pal().success
            } else if is_marked {
                pal().marked
            } else {
                pal().accent
            };
            let block = Block::bordered()
                .border_type(border)
                .border_style(Style::new().fg(color));
            f.render_widget(block, cell);
        }

        // Image or icon, centered in its box.
        let img_box = Rect::new(cell.x + 1 + (tw - iw) / 2, cell.y + 1, iw, ih);
        if let Some(Thumb::Ready(_, proto)) = app.thumbs.get(&e.path) {
            let s = proto.size();
            let r = Rect::new(
                img_box.x + iw.saturating_sub(s.width) / 2,
                img_box.y + ih.saturating_sub(s.height) / 2,
                s.width.min(iw),
                s.height.min(ih),
            );
            if !dialog.is_some_and(|d| intersects(d, r)) {
                f.render_widget(Image::new(proto), r);
            }
        }

        // Name (two lines) and type.
        let mut style = Style::new();
        if e.is_dir {
            style = style.add_modifier(Modifier::BOLD);
        }
        if is_marked {
            style = style.fg(pal().marked);
        }
        if is_cut {
            style = style.add_modifier(Modifier::DIM | Modifier::ITALIC);
        }
        if is_cursor {
            style = style.fg(pal().accent_text).bg(if is_marked { pal().marked } else { pal().accent });
        }
        if is_drop {
            style = style.fg(pal().accent_text).bg(pal().success);
        }
        let prefix = if is_marked { "✓ " } else { "" };
        let name = format!("{prefix}{}", e.name);
        let lines: Vec<Line> = wrap_name(&name, tw as usize, 2)
            .into_iter()
            .map(|l| Line::from(Span::styled(l, style)))
            .collect();
        let name_area = Rect::new(cell.x + 1, img_box.bottom(), tw, 2);
        f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), name_area);

        let (label, lstyle) = type_label(e);
        let type_area = Rect::new(cell.x + 1, img_box.bottom() + 2, tw, 1);
        f.render_widget(
            Paragraph::new(truncate(&label, tw as usize))
                .style(lstyle)
                .alignment(Alignment::Center),
            type_area,
        );
    }

    draw_scrollbar(f, area, total_rows, vis_rows, app.scroll_row);
}

/// Scroll indicator on the right edge of `area`.
fn draw_scrollbar(f: &mut Frame, area: Rect, total: usize, visible: usize, pos: usize) {
    if total <= visible || area.height == 0 {
        return;
    }
    let h = area.height as usize;
    let thumb = (h * visible / total).max(1);
    let top = (h - thumb) * pos / (total - visible);
    for i in 0..thumb {
        let r = Rect::new(area.right() - 1, area.y + (top + i) as u16, 1, 1);
        f.render_widget(Paragraph::new("▐").style(Style::new().fg(pal().dim)), r);
    }
}

/// Compact view: one item per row with a small icon and detail columns.
fn draw_list(f: &mut Frame, app: &mut App, area: Rect, dialog: Option<Rect>) {
    if area.height < 2 {
        return;
    }
    let (iw, ih) = app.image_box();
    let header = Rect::new(area.x, area.y, area.width, 1);
    let body = Rect::new(area.x, area.y + 1, area.width, area.height - 1);
    let vis_rows = (body.height / ih).max(1) as usize;
    let old_cols = app.hits.grid_cols;
    app.hits.grid_cols = 1;
    app.hits.visible_rows = vis_rows;
    if old_cols != 1 {
        app.ensure_visible();
    }
    let total = app.entries.len();
    app.scroll_row = app.scroll_row.min(total.saturating_sub(vis_rows));

    // Detail columns, right to left; the narrower the window, the fewer there are.
    let row_w = area.width.saturating_sub(1); // last column is the scrollbar
    let mut columns: Vec<(&str, u16, Option<Sort>)> = Vec::new();
    if row_w >= 100 {
        columns.push(("Permissions", 11, None));
    }
    if row_w >= 70 {
        columns.push(("Modified", 16, Some(Sort::Date)));
    }
    if row_w >= 34 {
        columns.push(("Size", 9, Some(Sort::Size)));
    }
    if row_w >= 50 {
        columns.push(("Type", if row_w >= 90 { 26 } else { 16 }, None));
    }
    let details_w: u16 = columns.iter().map(|c| c.1 + 2).sum();
    let name_x = area.x + 1 + iw + 1;
    let name_w = row_w.saturating_sub(1 + iw + 1 + details_w);
    // x position of each detail column.
    let mut xs = Vec::new();
    let mut x = area.x + row_w;
    for c in &columns {
        x -= c.1;
        xs.push(x);
        x -= 2;
    }

    // Header: clicking a sortable title sorts by it.
    let title = |text: &str, sort: Option<Sort>| {
        let active = sort == Some(app.sort);
        let style = if active {
            Style::new().fg(pal().accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(pal().dim)
        };
        (format!("{text}{}", if active { " ▾" } else { "" }), style)
    };
    let (text, style) = title("Name", Some(Sort::Name));
    let r = Rect::new(name_x, header.y, (text.width() as u16).min(name_w), 1);
    f.render_widget(Paragraph::new(text).style(style), r);
    app.hits.headers.push((r, Sort::Name));
    for (c, &cx) in columns.iter().zip(&xs) {
        let (text, style) = title(c.0, c.2);
        let r = Rect::new(cx, header.y, c.1, 1);
        f.render_widget(Paragraph::new(truncate(&text, c.1 as usize)).style(style), r);
        if let Some(sort) = c.2 {
            app.hits.headers.push((r, sort));
        }
    }

    if app.entries.is_empty() {
        let msg = Paragraph::new("(empty folder)")
            .style(Style::new().fg(pal().dim))
            .alignment(Alignment::Center);
        f.render_widget(msg, Rect::new(body.x, body.y + body.height / 2, body.width, 1));
        return;
    }

    let start = app.scroll_row;
    let end = (start + vis_rows).min(total);
    app.request_thumbs(start..end);
    let cut: Option<&Vec<std::path::PathBuf>> = app
        .clipboard
        .as_ref()
        .filter(|c| c.cut)
        .map(|c| &c.paths);

    for idx in start..end {
        let e = &app.entries[idx];
        let row = Rect::new(area.x, body.y + (idx - start) as u16 * ih, row_w, ih).intersection(body);
        if row.height < ih {
            continue;
        }
        app.hits.cells.push((row, idx));
        let text_y = row.y + (ih - 1) / 2;

        let is_cursor = idx == app.cursor;
        let is_marked = app.marked.contains(&e.path);
        let is_cut = cut.is_some_and(|c| c.contains(&e.path));
        let mut style = Style::new();
        let mut detail = Style::new().fg(pal().dim);
        if e.is_dir {
            style = style.add_modifier(Modifier::BOLD);
        }
        if is_marked {
            style = style.fg(pal().marked);
        }
        if is_cut {
            style = style.add_modifier(Modifier::DIM | Modifier::ITALIC);
        }
        let is_drop = app.drop_target() == Some(e.path.as_path());
        if is_cursor || is_drop {
            let bg = if is_drop {
                pal().success
            } else if is_marked {
                pal().marked
            } else {
                pal().accent
            };
            style = style.fg(pal().accent_text).bg(bg);
            detail = style;
            // Highlight the whole text line, not just the words.
            let line = Rect::new(name_x.saturating_sub(1), text_y, row_w - (iw + 1), 1);
            f.render_widget(Block::new().style(style), line);
        }

        if let Some(Thumb::Ready(_, proto)) = app.thumbs.get(&e.path) {
            let s = proto.size();
            let r = Rect::new(
                area.x + 1 + iw.saturating_sub(s.width) / 2,
                row.y + ih.saturating_sub(s.height) / 2,
                s.width.min(iw),
                s.height.min(ih),
            );
            if !dialog.is_some_and(|d| intersects(d, r)) {
                f.render_widget(Image::new(proto), r);
            }
        }

        let mut name = format!("{}{}", if is_marked { "✓ " } else { "" }, e.name);
        if e.is_dir {
            name.push('/');
        }
        if let Some(t) = &e.link_target {
            name.push_str(&format!(" → {}", t.display()));
        }
        f.render_widget(
            Paragraph::new(truncate(&name, name_w as usize)).style(style),
            Rect::new(name_x, text_y, name_w, 1),
        );
        for (c, &cx) in columns.iter().zip(&xs) {
            let (text, cstyle) = match c.0 {
                "Type" => {
                    let (label, lstyle) = type_label(e);
                    (label, if e.readable || is_cursor { detail } else { lstyle })
                }
                "Size" if e.is_dir => (String::new(), detail),
                "Size" => (fsops::human_size(e.size), detail),
                "Modified" => (fsops::format_time(e.mtime), detail),
                _ => (fsops::mode_string(e.mode), detail),
            };
            let para = Paragraph::new(truncate(&text, c.1 as usize)).style(cstyle);
            let para = if c.0 == "Size" { para.alignment(Alignment::Right) } else { para };
            f.render_widget(para, Rect::new(cx, text_y, c.1, 1));
        }
    }
    draw_scrollbar(f, body, total, vis_rows, app.scroll_row);
}

fn draw_preview(f: &mut Frame, app: &mut App, area: Rect, dialog: Option<Rect>) {
    if area.height < 3 {
        return;
    }
    let body = Rect::new(area.x + 1, area.y, area.width.saturating_sub(2), area.height - 1);
    let hint = Rect::new(area.x, area.bottom() - 1, area.width, 1);
    app.ensure_preview(body.width, body.height);
    app.hits.preview = Some(area);
    let total = app.entries.len();
    let position = format!("{} of {total}", app.cursor + 1);
    let Some(p) = app.preview.as_mut() else { return };

    let centered = |f: &mut Frame, lines: &[String]| {
        let h = (lines.len() as u16).min(body.height);
        let r = Rect::new(body.x, body.y + (body.height - h) / 2, body.width, h);
        let text: Vec<Line> = lines.iter().map(|l| Line::raw(l.as_str())).collect();
        f.render_widget(
            Paragraph::new(text)
                .style(Style::new().fg(pal().dim))
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true }),
            r,
        );
    };
    let mut keys = "←/→ previous/next · Enter open · Esc close";
    match &p.content {
        PreviewContent::Loading => centered(f, &["Loading…".to_string()]),
        PreviewContent::Info(lines) => centered(f, lines),
        PreviewContent::Image(proto) => {
            let s = proto.size();
            let r = Rect::new(
                body.x + body.width.saturating_sub(s.width) / 2,
                body.y + body.height.saturating_sub(s.height) / 2,
                s.width.min(body.width),
                s.height.min(body.height),
            );
            if !dialog.is_some_and(|d| intersects(d, r)) {
                f.render_widget(Image::new(proto), r);
            }
        }
        PreviewContent::Text(lines) => {
            keys = "↑/↓ scroll · ←/→ previous/next · Enter open · Esc close";
            p.scroll = p.scroll.min(lines.len().saturating_sub(body.height as usize));
            let text: Vec<Line> = lines
                .iter()
                .skip(p.scroll)
                .take(body.height as usize)
                .map(|l| Line::raw(l.as_str()))
                .collect();
            f.render_widget(Paragraph::new(text), body);
        }
    }
    f.render_widget(
        Paragraph::new(format!("{position} · {keys}"))
            .style(Style::new().fg(pal().dim))
            .alignment(Alignment::Center),
        hint,
    );
}

/// "Copying 3 items… 45% · 1.2 GB of 2.6 GB · Esc cancels"
fn busy_text(b: &crate::app::Busy) -> String {
    let p = &b.progress;
    let (done, total) = (
        p.bytes_done.load(Ordering::Relaxed),
        p.bytes_total.load(Ordering::Relaxed),
    );
    let (idone, itotal) = (
        p.items_done.load(Ordering::Relaxed),
        p.items_total.load(Ordering::Relaxed),
    );
    let detail = if total > 0 {
        let pct = (done.min(total) * 100 / total) as usize;
        let filled = pct / 10;
        format!(
            " {}{} {pct}% · {} of {}",
            "█".repeat(filled),
            "░".repeat(10 - filled),
            fsops::human_size(done),
            fsops::human_size(total)
        )
    } else if itotal > 1 {
        format!(" {idone} of {itotal}")
    } else {
        String::new()
    };
    let tail = if p.canceled() { "canceling…" } else { "Esc cancels" };
    format!(" ⏳ {}…{detail} · {tail}", b.label)
}

fn draw_info(f: &mut Frame, app: &App, area: Rect) {
    let n = app.entries.len();
    let mut right = if app.filter.is_empty() {
        format!("{n} item{}", if n == 1 { "" } else { "s" })
    } else {
        format!("filter “{}”: {n} of {}", app.filter, app.total_entries())
    };
    if !app.marked.is_empty() {
        let n = app.marked.len();
        right.push_str(&format!(" · {n} marked"));
    }
    if let Some(c) = &app.clipboard {
        right.push_str(&format!(
            " · clipboard: {} ({})",
            c.paths.len(),
            if c.cut { "move" } else { "copy" }
        ));
    }
    right.push_str(&format!(" · {} ", protocol_name(app.picker.protocol_type())));
    let right_w = (right.width() as u16).min(area.width / 2);
    // One blank column always separates the two halves.
    let left_area = Rect::new(area.x, area.y, (area.width - right_w).saturating_sub(1), 1);
    let right_area = Rect::new(area.right() - right_w, area.y, right_w, 1);

    if app.filter_input {
        let text = format!(" / {}", app.filter);
        let x = left_area.x + (text.width() as u16).min(left_area.width.saturating_sub(1));
        let line = Line::from(vec![
            Span::styled(text, Style::new().fg(pal().accent).add_modifier(Modifier::BOLD)),
            Span::styled("   Enter keeps the filter · Esc clears it", Style::new().fg(pal().dim)),
        ]);
        f.render_widget(Paragraph::new(line), left_area);
        f.set_cursor_position(Position::new(x, left_area.y));
        f.render_widget(
            Paragraph::new(truncate(&right, right_w as usize))
                .style(Style::new().fg(pal().dim))
                .alignment(Alignment::Right),
            right_area,
        );
        return;
    }
    let dragging = app.drag.as_ref().filter(|d| d.active);
    let left: Line = if let Some(d) = dragging {
        let n = d.sources.len();
        let what = format!("{n} item{}", if n == 1 { "" } else { "s" });
        let verb = if d.copy { "Copy" } else { "Move" };
        let text = match &d.target {
            Some(t) => format!(
                " {verb} {what} to “{}” — release to drop",
                t.file_name().map_or_else(|| t.display().to_string(), |x| x.to_string_lossy().into_owned())
            ),
            None => format!(" Dragging {what}: drop on a folder or on the path above (Ctrl copies)"),
        };
        Line::styled(text, Style::new().fg(pal().success))
    } else if let Some(busy) = &app.busy {
        Line::styled(busy_text(busy), Style::new().fg(pal().marked))
    } else if let Some((msg, is_err)) = &app.status {
        let color = if *is_err { pal().error } else { pal().success };
        Line::styled(format!(" {msg}"), Style::new().fg(color))
    } else if let Some(e) = app.current() {
        let mut spans = vec![
            Span::styled(format!(" {}", e.name), Style::new().add_modifier(Modifier::BOLD)),
            Span::raw("  "),
        ];
        if let Some(t) = &e.link_target {
            spans.push(Span::styled(format!("→ {}  ", t.display()), Style::new().fg(pal().accent)));
        }
        spans.push(Span::styled(
            if e.is_dir { "inode/directory".to_string() } else { e.mime.clone() },
            Style::new().fg(pal().accent),
        ));
        if !e.is_dir {
            spans.push(Span::raw(format!("  {}", fsops::human_size(e.size))));
        }
        spans.push(Span::styled(
            format!(
                "  {} {}:{}",
                fsops::mode_string(e.mode),
                fsops::user_name(e.uid),
                fsops::group_name(e.gid)
            ),
            if e.readable { Style::new().fg(pal().dim) } else { Style::new().fg(pal().error) },
        ));
        spans.push(Span::styled(
            format!("  {}", fsops::format_time(e.mtime)),
            Style::new().fg(pal().dim),
        ));
        Line::from(spans)
    } else {
        Line::raw("")
    };
    let overflow = left.width() > left_area.width as usize;
    f.render_widget(Paragraph::new(left), left_area);
    if overflow && left_area.width > 0 {
        let r = Rect::new(left_area.right() - 1, left_area.y, 1, 1);
        f.render_widget(Paragraph::new("…").style(Style::new().fg(pal().dim)), r);
    }
    f.render_widget(
        Paragraph::new(truncate(&right, right_w as usize))
            .style(Style::new().fg(pal().dim))
            .alignment(Alignment::Right),
        right_area,
    );
}

const BUTTONS: [(&str, &str, Action); 19] = [
    // Only shown inside a network location.
    ("u", "Disconnect", Action::Disconnect),
    ("c", "Copy", Action::Copy),
    ("x", "Cut", Action::Cut),
    ("v", "Paste", Action::Paste),
    ("d", "Trash", Action::Trash),
    ("D", "Delete", Action::Delete),
    ("r", "Rename", Action::Rename),
    ("n", "New folder", Action::NewDir),
    ("Tab", "Preview", Action::Preview),
    ("z", "Compress", Action::Compress),
    ("e", "Extract", Action::Extract),
    ("o", "Drag out", Action::DragOut),
    ("t", "View", Action::View),
    ("/", "Filter", Action::Filter),
    ("b", "Bookmarks", Action::Bookmarks),
    ("g", "Go to", Action::Goto),
    (".", "Hidden", Action::ToggleHidden),
    ("s", "Sort", Action::Sort),
    ("?", "Help", Action::Help),
];

fn button_width(key: &str, label: &str) -> u16 {
    (key.width() + label.width() + 3) as u16
}

/// The buttons to show: "Disconnect" only makes sense in a network location.
fn toolbar_buttons(remote: bool) -> impl Iterator<Item = &'static (&'static str, &'static str, Action)> {
    BUTTONS
        .iter()
        .filter(move |b| remote || b.2 != Action::Disconnect)
}

/// (x offset, row) of every toolbar button for a window `width` columns wide.
fn toolbar_layout(width: u16, remote: bool) -> Vec<(u16, u16)> {
    let (mut x, mut row) = (0u16, 0u16);
    toolbar_buttons(remote)
        .map(|(key, label, _)| {
            let w = button_width(key, label);
            if x > 0 && x + w > width {
                x = 0;
                row += 1;
            }
            let pos = (x, row);
            x += w + 1;
            pos
        })
        .collect()
}

fn draw_toolbar(f: &mut Frame, app: &mut App, area: Rect) {
    let has_sel = !app.entries.is_empty();
    let w = app.dir_writable;
    let remote = crate::remote::is_remote(&app.cwd);
    let layout = toolbar_layout(area.width, remote);
    for (&(key, label, action), (x, row)) in toolbar_buttons(remote).zip(layout) {
        let enabled = match action {
            Action::Copy => has_sel,
            Action::Cut | Action::Trash | Action::Delete | Action::Rename => has_sel && w,
            Action::Compress | Action::Extract => has_sel && w,
            Action::DragOut => has_sel,
            Action::Paste => app.clipboard.is_some() && w,
            Action::NewDir => w,
            _ => true,
        };
        let text_w = button_width(key, label).min(area.width.saturating_sub(x));
        if row >= area.height || text_w == 0 {
            break;
        }
        let (kstyle, lstyle) = if enabled {
            (
                Style::new().fg(pal().accent_text).bg(pal().accent).add_modifier(Modifier::BOLD),
                Style::new().fg(pal().button_text).bg(pal().button),
            )
        } else {
            (
                Style::new().fg(pal().accent_text).bg(pal().button),
                Style::new().fg(pal().dim),
            )
        };
        let line = Line::from(vec![
            Span::styled(format!(" {key} "), kstyle),
            Span::styled(format!("{label} "), lstyle),
        ]);
        let r = Rect::new(area.x + x, area.y + row, text_w, 1);
        f.render_widget(Paragraph::new(line), r);
        // Disabled buttons are clickable too: they explain why the action isn't allowed.
        app.hits.buttons.push((r, action));
    }
}

fn dialog_inner_width(d: &Dialog, screen: Rect) -> u16 {
    let buttons: usize = d.buttons.iter().map(|(l, _)| l.width() + 6).sum();
    let longest = d
        .lines
        .iter()
        .map(|l| l.width())
        .chain(d.items.iter().map(|(l, _)| l.width() + 2))
        .chain([d.title.width() + 2, buttons, 34])
        .max()
        .unwrap_or(34);
    (longest as u16).min(72).min(screen.width.saturating_sub(6)).max(10)
}

fn wrapped_height(line: &str, width: u16) -> u16 {
    (line.width().max(1) as u16).div_ceil(width.max(1)) + if line.width() as u16 > width { 1 } else { 0 }
}

fn dialog_rect(d: &Dialog, screen: Rect) -> Rect {
    let iw = dialog_inner_width(d, screen);
    let text_h: u16 = d.lines.iter().map(|l| wrapped_height(l, iw)).sum();
    let input_h = if d.input.is_some() { 2 } else { 0 };
    let items_h = if d.items.is_empty() { 0 } else { d.items.len() as u16 + 1 };
    let h = (text_h + input_h + items_h + 2 + 2).min(screen.height);
    let w = (iw + 4).min(screen.width);
    Rect::new(
        screen.x + (screen.width - w) / 2,
        screen.y + (screen.height - h) / 2,
        w,
        h,
    )
}

fn draw_dialog(f: &mut Frame, app: &mut App, rect: Rect) {
    let Some(d) = app.dialog.as_ref() else { return };
    let color = if d.danger { pal().error } else { pal().accent };
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(color))
        .title(Span::styled(
            format!(" {} ", d.title),
            Style::new().fg(color).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let inner = Rect::new(
        inner.x + 1,
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    );
    if inner.height < 2 || inner.width < 4 {
        return;
    }

    let buttons_y = inner.bottom() - 1;
    let input_h = if d.input.is_some() { 2 } else { 0 };
    let items_h = if d.items.is_empty() { 0 } else { d.items.len() as u16 + 1 };
    let text_area = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(1 + input_h + items_h + 1),
    );
    let text: Vec<Line> = d.lines.iter().map(|l| Line::raw(l.as_str())).collect();
    f.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), text_area);

    let mut item_hits = Vec::new();
    for (i, (label, _)) in d.items.iter().enumerate() {
        let r = Rect::new(inner.x, text_area.bottom() + i as u16, inner.width, 1);
        if r.y >= buttons_y {
            break;
        }
        f.render_widget(
            Paragraph::new(format!(" {}", truncate(label, inner.width.saturating_sub(2) as usize)))
                .style(Style::new().fg(pal().accent)),
            r,
        );
        item_hits.push((r, i));
    }

    if let Some(value) = &d.input {
        let r = Rect::new(inner.x, text_area.bottom(), inner.width, 1);
        // If the text doesn't fit, show its end (where the cursor is).
        let max = r.width.saturating_sub(1) as usize;
        let mut shown = String::new();
        for ch in value.chars().rev() {
            if shown.width() + ch.width().unwrap_or(0) > max {
                break;
            }
            shown.insert(0, ch);
        }
        let cursor_x = r.x + shown.width() as u16;
        f.render_widget(
            Paragraph::new(shown).style(Style::new().bg(pal().button).fg(pal().button_text)),
            r,
        );
        f.set_cursor_position(Position::new(cursor_x, r.y));
    }

    let total: u16 = d.buttons.iter().map(|(l, _)| l.width() as u16 + 4).sum::<u16>()
        + 2 * d.buttons.len().saturating_sub(1) as u16;
    let mut x = inner.x + inner.width.saturating_sub(total) / 2;
    for (i, (label, _)) in d.buttons.iter().enumerate() {
        let w = label.width() as u16 + 4;
        if x + w > inner.right() {
            break;
        }
        let style = if i == d.focus {
            Style::new().fg(pal().accent_text).bg(color).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(pal().button_text).bg(pal().button)
        };
        let r = Rect::new(x, buttons_y, w, 1);
        f.render_widget(
            Paragraph::new(format!("  {label}  ")).style(style),
            r,
        );
        app.hits.dialog_buttons.push((r, i));
        x += w + 2;
    }
    app.hits.dialog_items = item_hits;
}
