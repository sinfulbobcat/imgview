mod files;
mod settings;
mod thumbs;

use files::{Entry, Prefs, SortKey};
use gtk::{gdk, gio, glib, pango, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;
use thumbs::Thumbs;

const APP_ID: &str = "dev.local.ImgView";
const TITLE: &str = "Image viewer";
const THUMB: i32 = 176;
/// Tile width including its 6px margins; used to pick the column count.
const CELL: i32 = THUMB + 12;
/// Each gallery row widget owns this many tiles and shows as many as fit.
const MAX_COLS: i32 = 16;

// Separators for the row strings kept in the list model. Paths never
// contain these control characters in practice.
/// Scale change per zoom step, mouse-wheel notch or key press.
const ZOOM_STEP: f64 = 1.25;
const ZOOM_MIN: f64 = 0.05;
const ZOOM_MAX: f64 = 32.0;

const US: char = '\u{1f}';
const RS: char = '\u{1e}';

// Theme-derived only: translucent tints of the text colour, no fixed colours.
const CSS: &str = "
.tile-thumb { background-color: alpha(currentColor, 0.07); border-radius: 10px; }
.tile-dir { font-size: 0.8em; opacity: 0.6; }
.group-head { border-bottom: 1px solid alpha(currentColor, 0.12); padding-bottom: 6px; }
.group-name { font-size: 1.15em; font-weight: 700; }
.group-sub { opacity: 0.6; }
.empty-title { font-size: 1.3em; font-weight: 700; }
.empty-hint { opacity: 0.6; line-height: 1.5; }
";

thread_local! {
    // Shared by every window; created lazily on the main thread.
    static THUMBS: Rc<Thumbs> = Thumbs::new();
    // Keeps each window's state alive until the window closes.
    static WINDOWS: RefCell<Vec<Ui>> = RefCell::new(Vec::new());
}

#[derive(Default)]
struct State {
    files: Rc<Vec<PathBuf>>,
    index: usize,
    /// Scan result, kept in display order.
    entries: Vec<Entry>,
    gallery_files: Rc<Vec<PathBuf>>,
    index_of: HashMap<PathBuf, usize>,
    /// Row number of each entry, so the viewer can scroll the gallery back.
    row_of: Vec<u32>,
    folders: Vec<PathBuf>,
    prefs: Prefs,
    cols: usize,
    gallery: bool,
    /// None fits the window; Some(f) is a scale where 1.0 is actual size.
    zoom: Option<f64>,
    /// Target scroll position to apply once ScrolledWindow updates its bounds.
    pending_scroll: Option<(f64, f64)>,
    gallery_loaded: bool,
    load_gen: u64,
    scan_gen: u64,
}

struct Inner {
    win: gtk::ApplicationWindow,
    stack: gtk::Stack,
    gallery_stack: gtk::Stack,
    scroller: gtk::ScrolledWindow,
    frame: gtk::ScrolledWindow,
    picture: gtk::Picture,
    list: gtk::ListView,
    grid_scroller: gtk::ScrolledWindow,
    store: gtk::StringList,
    mode_btn: gtk::Button,
    zoom_btn: gtk::Button,
    prev_btn: gtk::Button,
    next_btn: gtk::Button,
    sort_btn: gtk::MenuButton,
    prev_a: gio::SimpleAction,
    next_a: gio::SimpleAction,
    state: RefCell<State>,
}

#[derive(Clone)]
struct Ui(Rc<Inner>);

impl Deref for Ui {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

fn icon_button(icon: &str, tip: &str, action: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.set_tooltip_text(Some(tip));
    b.set_action_name(Some(action));
    b
}

// ---- row text helpers (rows are plain strings in a StringList) ----

fn pretty_path(p: &Path) -> String {
    let home = glib::home_dir();
    match p.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.to_string_lossy().into_owned(),
    }
}

fn human(n: u64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 3 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

fn fmt_date(secs: u64) -> String {
    glib::DateTime::from_unix_local(secs as i64)
        .ok()
        .and_then(|d| d.format("%Y-%m-%d").ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// Second caption line under a tile: what the current sort is about, plus
/// the folder name when folders are not grouped.
fn tile_info(e: &Entry, p: Prefs) -> String {
    let extra = match p.key {
        SortKey::Date => fmt_date(e.mtime),
        SortKey::Size => human(e.size),
        SortKey::Name => String::new(),
    };
    if p.group {
        return extra;
    }
    let dir = e
        .path
        .parent()
        .and_then(|d| d.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if extra.is_empty() {
        dir
    } else {
        format!("{dir} \u{b7} {extra}")
    }
}

fn header_row(file: &Path, count: usize) -> String {
    let dir = file.parent().unwrap_or_else(|| Path::new("/"));
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.to_string_lossy().into_owned());
    let sub = dir.parent().map(pretty_path).unwrap_or_default();
    let noun = if count == 1 { "image" } else { "images" };
    format!("H{US}{name}{US}{sub}{US}{count} {noun}")
}

/// Turns the ordered entries into list rows: a header row per folder (when
/// grouped) followed by rows of `cols` tiles. Also returns each entry's row.
fn build_rows(entries: &[Entry], p: Prefs, cols: usize) -> (Vec<String>, Vec<u32>) {
    let mut rows: Vec<String> = Vec::new();
    let mut row_of: Vec<u32> = Vec::with_capacity(entries.len());

    let mut groups: Vec<(usize, usize)> = Vec::new();
    if p.group {
        let mut s = 0;
        for i in 1..=entries.len() {
            if i == entries.len() || entries[i].path.parent() != entries[s].path.parent() {
                groups.push((s, i));
                s = i;
            }
        }
    } else if !entries.is_empty() {
        groups.push((0, entries.len()));
    }

    for (s, e) in groups {
        if p.group {
            rows.push(header_row(&entries[s].path, e - s));
        }
        let mut a = s;
        while a < e {
            let b = (a + cols).min(e);
            let r = rows.len() as u32;
            let mut row = String::from("T");
            for en in &entries[a..b] {
                row.push(US);
                row.push_str(&en.path.to_string_lossy());
                row.push(RS);
                row.push_str(&tile_info(en, p));
                row_of.push(r);
            }
            rows.push(row);
            a = b;
        }
    }
    (rows, row_of)
}

// ---- gallery widgets ----

fn find_picture(w: &gtk::Widget) -> Option<gtk::Picture> {
    if let Some(p) = w.downcast_ref::<gtk::Picture>() {
        return Some(p.clone());
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        if let Some(p) = find_picture(&ch) {
            return Some(p);
        }
        c = ch.next_sibling();
    }
    None
}

fn tile_parts(col: &gtk::Widget) -> Option<(gtk::Picture, gtk::Label, gtk::Label)> {
    let frame = col.first_child()?;
    let pic = find_picture(&frame)?;
    let name = frame.next_sibling()?.downcast::<gtk::Label>().ok()?;
    let dir = name.next_sibling()?.downcast::<gtk::Label>().ok()?;
    Some((pic, name, dir))
}

fn make_tile(on_open: Rc<dyn Fn(PathBuf)>) -> gtk::Box {
    let pic = gtk::Picture::new();
    pic.set_content_fit(gtk::ContentFit::Contain);
    // The scrolled window pins the natural size to THUMB, so wide or tall
    // textures cannot stretch the row.
    let frame = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&pic)
        .build();
    frame.set_size_request(THUMB, THUMB);
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.set_can_target(false);
    frame.add_css_class("tile-thumb");

    let name = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(1)
        .build();
    let dir = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::Middle)
        .max_width_chars(1)
        .build();
    dir.add_css_class("tile-dir");

    let col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    col.set_margin_top(6);
    col.set_margin_bottom(6);
    col.set_margin_start(6);
    col.set_margin_end(6);
    col.set_cursor_from_name(Some("pointer"));
    col.append(&frame);
    col.append(&name);
    col.append(&dir);

    // The tile's tooltip holds its full path, set when the row is bound.
    let click = gtk::GestureClick::new();
    let weak = col.downgrade();
    click.connect_released(move |_, _, _, _| {
        if let Some(c) = weak.upgrade() {
            if let Some(t) = c.tooltip_text() {
                on_open(PathBuf::from(t.as_str()));
            }
        }
    });
    col.add_controller(click);
    col
}

fn make_factory(thumbs: Rc<Thumbs>, on_open: Rc<dyn Fn(PathBuf)>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();

    factory.connect_setup(move |_, obj| {
        let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        item.set_activatable(false);
        item.set_selectable(false);

        let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        head.add_css_class("group-head");
        head.set_margin_top(24);
        head.set_margin_bottom(6);
        head.set_margin_start(12);
        head.set_margin_end(12);
        let name = gtk::Label::builder().xalign(0.0).build();
        name.add_css_class("group-name");
        let sub = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::Start)
            .max_width_chars(1)
            .build();
        sub.add_css_class("group-sub");
        let count = gtk::Label::builder().xalign(1.0).build();
        count.add_css_class("group-sub");
        head.append(&name);
        head.append(&sub);
        head.append(&count);

        let tiles = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tiles.set_margin_start(6);
        tiles.set_margin_end(6);
        for _ in 0..MAX_COLS {
            tiles.append(&make_tile(on_open.clone()));
        }

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&head);
        root.append(&tiles);
        item.set_child(Some(&root));
    });

    let t = thumbs.clone();
    factory.connect_bind(move |_, obj| {
        let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(row) = item.item().and_downcast::<gtk::StringObject>() else {
            return;
        };
        let Some(root) = item.child() else { return };
        let Some(head) = root.first_child() else {
            return;
        };
        let Some(tiles) = head.next_sibling() else {
            return;
        };
        let text = row.string();
        let mut parts = text.split(US);

        if parts.next() == Some("H") {
            head.set_visible(true);
            tiles.set_visible(false);
            let mut w = head.first_child();
            for part in parts {
                let Some(l) = w else { break };
                if let Some(lb) = l.downcast_ref::<gtk::Label>() {
                    lb.set_text(part);
                }
                w = l.next_sibling();
            }
        } else {
            head.set_visible(false);
            tiles.set_visible(true);
            let mut w = tiles.first_child();
            for part in parts {
                let Some(col) = w else { break };
                w = col.next_sibling();
                let (path, info) = part.split_once(RS).unwrap_or((part, ""));
                if let Some((pic, name, dir)) = tile_parts(&col) {
                    let p = PathBuf::from(path);
                    name.set_text(
                        &p.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    );
                    dir.set_text(info);
                    dir.set_visible(!info.is_empty());
                    col.set_tooltip_text(Some(path));
                    col.set_visible(true);
                    t.request(&p, &pic);
                }
            }
            // Hide the unused tail of the tile pool.
            while let Some(col) = w {
                col.set_visible(false);
                w = col.next_sibling();
            }
        }
    });

    factory.connect_unbind(move |_, obj| {
        let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(root) = item.child() else { return };
        let Some(tiles) = root.first_child().and_then(|h| h.next_sibling()) else {
            return;
        };
        let mut w = tiles.first_child();
        while let Some(col) = w {
            w = col.next_sibling();
            if let (Some((pic, _, _)), Some(tip)) = (tile_parts(&col), col.tooltip_text()) {
                thumbs.release(Path::new(tip.as_str()), &pic);
            }
        }
    });

    factory
}

impl Ui {
    fn new(app: &gtk::Application) -> Ui {
        let thumbs = THUMBS.with(|t| t.clone());

        let win = gtk::ApplicationWindow::builder()
            .application(app)
            .default_width(920)
            .default_height(720)
            .title(TITLE)
            .build();
        let header = gtk::HeaderBar::new();
        win.set_titlebar(Some(&header));

        let open_btn = icon_button("document-open-symbolic", "Open (Ctrl+O)", "win.open");
        let prev_btn = icon_button("go-previous-symbolic", "Previous (Left)", "win.prev");
        let next_btn = icon_button("go-next-symbolic", "Next (Right)", "win.next");
        header.pack_start(&open_btn);
        header.pack_start(&prev_btn);
        header.pack_start(&next_btn);

        // Sort and group menu; its actions are registered in wire().
        let menu = gio::Menu::new();
        let by = gio::Menu::new();
        by.append(Some("Name"), Some("win.sort::name"));
        by.append(Some("Date modified"), Some("win.sort::date"));
        by.append(Some("Size"), Some("win.sort::size"));
        menu.append_section(Some("Sort by"), &by);
        let ord = gio::Menu::new();
        ord.append(Some("Ascending"), Some("win.order::asc"));
        ord.append(Some("Descending"), Some("win.order::desc"));
        menu.append_section(Some("Order"), &ord);
        let grp = gio::Menu::new();
        grp.append(Some("Group by folder"), Some("win.group"));
        menu.append_section(None, &grp);
        let sort_btn = gtk::MenuButton::builder()
            .icon_name("view-sort-descending-symbolic")
            .tooltip_text("Sort and group")
            .menu_model(&menu)
            .build();

        let mode_btn = icon_button("view-grid-symbolic", "Gallery (Ctrl+G)", "win.mode");
        let settings_btn = icon_button(
            "preferences-system-symbolic",
            "Settings (Ctrl+,)",
            "win.settings",
        );
        let zoom_btn = icon_button("zoom-original-symbolic", "Actual size (Ctrl+1)", "win.zoom");
        header.pack_end(&mode_btn);
        header.pack_end(&settings_btn);
        header.pack_end(&sort_btn);
        header.pack_end(&zoom_btn);

        // Viewer page.
        let picture = gtk::Picture::new();
        let frame = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(&picture)
            .build();
        frame.set_can_target(false);
        let scroller = gtk::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&frame)
            .build();

        // Gallery page: a virtualised list whose rows are folder headers or
        // rows of tiles.
        let slot: Rc<RefCell<Weak<Inner>>> = Rc::new(RefCell::new(Weak::new()));
        let on_open: Rc<dyn Fn(PathBuf)> = {
            let slot = slot.clone();
            Rc::new(move |p: PathBuf| {
                let inner = slot.borrow().upgrade();
                if let Some(i) = inner {
                    Ui(i).open_gallery_path(&p);
                }
            })
        };
        let store = gtk::StringList::new(&[]);
        let list = gtk::ListView::new(
            Some(gtk::NoSelection::new(Some(store.clone()))),
            Some(make_factory(thumbs, on_open)),
        );
        let grid_scroller = gtk::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&list)
            .build();

        let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
        empty.set_halign(gtk::Align::Center);
        empty.set_valign(gtk::Align::Center);
        let empty_title = gtk::Label::new(Some("No images yet"));
        empty_title.add_css_class("empty-title");
        let empty_hint = gtk::Label::new(Some(
            "Add folders in settings (Ctrl+,) to fill the gallery,\n\
             or open an image (Ctrl+O).\n\n\
             Ctrl+G  gallery or viewer\n\
             Ctrl+1  actual size\n\
             Ctrl+R  reload",
        ));
        empty_hint.add_css_class("empty-hint");
        empty_hint.set_justify(gtk::Justification::Center);
        empty.append(&empty_title);
        empty.append(&empty_hint);

        let gallery_stack = gtk::Stack::new();
        gallery_stack.add_named(&grid_scroller, Some("grid"));
        gallery_stack.add_named(&empty, Some("empty"));
        gallery_stack.set_visible_child_name("empty");

        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(150)
            .build();
        stack.add_named(&gallery_stack, Some("gallery"));
        stack.add_named(&scroller, Some("viewer"));
        win.set_child(Some(&stack));

        let prev_a = gio::SimpleAction::new("prev", None);
        let next_a = gio::SimpleAction::new("next", None);
        win.add_action(&prev_a);
        win.add_action(&next_a);

        let state = State {
            folders: files::load_folders(),
            prefs: files::load_prefs(),
            gallery: true,
            ..State::default()
        };

        let ui = Ui(Rc::new(Inner {
            win,
            stack,
            gallery_stack,
            scroller,
            frame,
            picture,
            list,
            grid_scroller,
            store,
            mode_btn,
            zoom_btn,
            prev_btn,
            next_btn,
            sort_btn,
            prev_a,
            next_a,
            state: RefCell::new(state),
        }));
        *slot.borrow_mut() = Rc::downgrade(&ui.0);
        ui.wire();
        ui.apply_zoom();
        ui.set_mode(true);

        WINDOWS.with(|w| w.borrow_mut().push(ui.clone()));
        let weak = Rc::downgrade(&ui.0);
        ui.win.connect_close_request(move |_| {
            if let Some(i) = weak.upgrade() {
                WINDOWS.with(|w| w.borrow_mut().retain(|u| !Rc::ptr_eq(&u.0, &i)));
            }
            glib::Propagation::Proceed
        });
        ui
    }

    fn action(&self, name: &str, f: impl Fn(&Ui) + 'static) {
        let a = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(&self.0);
        a.connect_activate(move |_, _| {
            if let Some(i) = weak.upgrade() {
                f(&Ui(i));
            }
        });
        self.win.add_action(&a);
    }

    fn apply_pending_scroll(&self) {
        let target = self.state.borrow_mut().pending_scroll.take();
        if let Some((nx, ny)) = target {
            self.scroller.hadjustment().set_value(nx);
            self.scroller.vadjustment().set_value(ny);
        }
    }

    fn wire(&self) {
        self.action("open", |u| u.choose_file());
        self.action("settings", |u| u.open_settings());
        self.action("mode", |u| u.toggle_mode());
        self.action("zoom", |u| u.toggle_zoom());
        self.action("zoom-in", |u| u.zoom_by(ZOOM_STEP));
        self.action("zoom-out", |u| u.zoom_by(1.0 / ZOOM_STEP));
        self.action("zoom-fit", |u| u.zoom_fit());
        self.action("reload", |u| u.reload());
        self.action("close", |u| u.win.close());

        let weak = Rc::downgrade(&self.0);
        self.prev_a.connect_activate(move |_, _| {
            if let Some(i) = weak.upgrade() {
                Ui(i).step(-1);
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.next_a.connect_activate(move |_, _| {
            if let Some(i) = weak.upgrade() {
                Ui(i).step(1);
            }
        });

        // Sort and group actions. Their state mirrors the saved prefs.
        let p = self.state.borrow().prefs;
        let sort_a = gio::SimpleAction::new_stateful(
            "sort",
            Some(glib::VariantTy::STRING),
            &p.key.as_str().to_variant(),
        );
        let weak = Rc::downgrade(&self.0);
        sort_a.connect_activate(move |_, v| {
            let Some(i) = weak.upgrade() else { return };
            let Some(v) = v.and_then(|v| v.str().map(|s| s.to_string())) else {
                return;
            };
            Ui(i).set_sort_key(SortKey::parse(&v));
        });
        self.win.add_action(&sort_a);

        let order_a = gio::SimpleAction::new_stateful(
            "order",
            Some(glib::VariantTy::STRING),
            &(if p.desc { "desc" } else { "asc" }).to_variant(),
        );
        let weak = Rc::downgrade(&self.0);
        order_a.connect_activate(move |_, v| {
            let Some(i) = weak.upgrade() else { return };
            let Some(v) = v.and_then(|v| v.str().map(|s| s.to_string())) else {
                return;
            };
            Ui(i).set_sort_desc(v == "desc");
        });
        self.win.add_action(&order_a);

        let group_a = gio::SimpleAction::new_stateful("group", None, &p.group.to_variant());
        let weak = Rc::downgrade(&self.0);
        group_a.connect_activate(move |_, _| {
            if let Some(i) = weak.upgrade() {
                Ui(i).toggle_group();
            }
        });
        self.win.add_action(&group_a);

        // Column count follows the window width; rebuild rows only when it
        // actually changes.
        let weak = Rc::downgrade(&self.0);
        self.list.add_tick_callback(move |w, _| {
            let Some(i) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            Ui(i).check_width(w.width());
            glib::ControlFlow::Continue
        });

        // Apply pending scroll as soon as ScrolledWindow updates its layout bounds.
        let weak = Rc::downgrade(&self.0);
        self.scroller.hadjustment().connect_changed(move |_| {
            if let Some(i) = weak.upgrade() {
                Ui(i).apply_pending_scroll();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.scroller.vadjustment().connect_changed(move |_| {
            if let Some(i) = weak.upgrade() {
                Ui(i).apply_pending_scroll();
            }
        });

        // Track the pointer accurately; None when outside the viewport so we fall back to center.
        let pointer = Rc::new(Cell::new(None::<(f64, f64)>));
        let motion = gtk::EventControllerMotion::new();
        let pt = pointer.clone();
        motion.connect_enter(move |_, x, y| pt.set(Some((x, y))));
        let pt = pointer.clone();
        motion.connect_motion(move |_, x, y| pt.set(Some((x, y))));
        let pt = pointer.clone();
        motion.connect_leave(move |_| pt.set(None));
        self.scroller.add_controller(motion);

        // Wheel: Ctrl zooms towards the pointer. Plain wheel pans while zoomed in
        // (Shift swaps the axis). Capture phase so the scrolled window does not
        // swallow the event first.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&self.0);
        let pt = pointer.clone();
        wheel.connect_scroll(move |c, dx, dy| {
            let Some(i) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let ui = Ui(i);
            let mods = c.current_event_state();
            if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                // Touchpads report pixel deltas (Surface); mouse wheels report notches (Wheel).
                let steps = match c.unit() {
                    gdk::ScrollUnit::Surface => (-dy / 120.0).clamp(-1.5, 1.5),
                    _ => (-dy).clamp(-2.0, 2.0),
                };
                if steps.abs() > 1e-4 {
                    ui.zoom_by_at(ZOOM_STEP.powf(steps), pt.get());
                }
                return glib::Propagation::Stop;
            }
            let panning = {
                let s = ui.state.borrow();
                s.zoom.is_some() && !s.gallery
            };
            if !panning {
                return glib::Propagation::Proceed;
            }
            ui.state.borrow_mut().pending_scroll = None;
            let (dx, dy) = if mods.contains(gdk::ModifierType::SHIFT_MASK) {
                (dy, dx)
            } else {
                (dx, dy)
            };
            let (h, v) = (ui.scroller.hadjustment(), ui.scroller.vadjustment());
            let mult = match c.unit() {
                gdk::ScrollUnit::Surface => 1.0,
                _ => h.page_size().powf(2.0 / 3.0),
            };
            h.set_value(h.value() + dx * mult);
            v.set_value(v.value() + dy * mult);
            glib::Propagation::Stop
        });
        self.scroller.add_controller(wheel);

        // Click and drag to pan while zoomed in.
        let drag = gtk::GestureDrag::new();
        let start = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
        let (weak, st) = (Rc::downgrade(&self.0), start.clone());
        drag.connect_drag_begin(move |_, _, _| {
            if let Some(i) = weak.upgrade() {
                i.state.borrow_mut().pending_scroll = None;
                st.set((
                    i.scroller.hadjustment().value(),
                    i.scroller.vadjustment().value(),
                ));
                if i.state.borrow().zoom.is_some() {
                    i.scroller.set_cursor_from_name(Some("grabbing"));
                }
            }
        });
        let weak = Rc::downgrade(&self.0);
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(i) = weak.upgrade() {
                if i.state.borrow().zoom.is_some() {
                    let (x, y) = start.get();
                    i.scroller.hadjustment().set_value(x - dx);
                    i.scroller.vadjustment().set_value(y - dy);
                }
            }
        });
        let weak = Rc::downgrade(&self.0);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(i) = weak.upgrade() {
                if i.state.borrow().zoom.is_some() {
                    i.scroller.set_cursor_from_name(Some("grab"));
                }
            }
        });
        self.scroller.add_controller(drag);

        // Pinch on touchpads and touchscreens, anchored to the pinch center.
        let pinch = gtk::GestureZoom::new();
        let base = Rc::new(Cell::new(1.0_f64));
        let (weak, b) = (Rc::downgrade(&self.0), base.clone());
        pinch.connect_begin(move |_, _| {
            if let Some(i) = weak.upgrade() {
                b.set(Ui(i).current_scale());
            }
        });
        let weak = Rc::downgrade(&self.0);
        let pt = pointer.clone();
        pinch.connect_scale_changed(move |g, scale| {
            if let Some(i) = weak.upgrade() {
                let anchor = g.bounding_box_center().or_else(|| pt.get());
                Ui(i).set_zoom_at(base.get() * scale, anchor);
            }
        });
        self.scroller.add_controller(pinch);

        // Double-click in the viewer toggles fit and actual size at the click position.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&self.0);
        click.connect_pressed(move |_, n, x, y| {
            if n == 2 {
                if let Some(i) = weak.upgrade() {
                    Ui(i).toggle_zoom_at(Some((x, y)));
                }
            }
        });
        self.scroller.add_controller(click);

        // Drop an image file on the window to view it.
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let weak = Rc::downgrade(&self.0);
        drop.connect_drop(move |_, value, _, _| {
            let Some(i) = weak.upgrade() else {
                return false;
            };
            if let Ok(list) = value.get::<gdk::FileList>() {
                if let Some(p) = list.files().first().and_then(|f| f.path()) {
                    if p.is_file() {
                        Ui(i).open_file(&p);
                        return true;
                    }
                }
            }
            false
        });
        self.win.add_controller(drop);
    }

    // ---- modes ----

    fn set_mode(&self, gallery: bool) {
        self.state.borrow_mut().gallery = gallery;
        self.stack
            .set_visible_child_name(if gallery { "gallery" } else { "viewer" });
        self.prev_a.set_enabled(!gallery);
        self.next_a.set_enabled(!gallery);
        self.prev_btn.set_visible(!gallery);
        self.next_btn.set_visible(!gallery);
        self.zoom_btn.set_visible(!gallery);
        self.sort_btn.set_visible(gallery);
        if gallery {
            self.mode_btn.set_icon_name("image-x-generic-symbolic");
            self.mode_btn.set_tooltip_text(Some("Viewer (Ctrl+G)"));
            self.win.set_title(Some(TITLE));
            let needs_scan = !self.state.borrow().gallery_loaded;
            if needs_scan {
                self.reload_gallery();
            }
        } else {
            self.mode_btn.set_icon_name("view-grid-symbolic");
            self.mode_btn.set_tooltip_text(Some("Gallery (Ctrl+G)"));
        }
    }

    fn toggle_mode(&self) {
        let gallery = self.state.borrow().gallery;
        if gallery {
            let (has_files, n) = {
                let s = self.state.borrow();
                (!s.files.is_empty(), s.gallery_files.len())
            };
            if has_files {
                self.set_mode(false);
            } else if n > 0 {
                self.open_gallery_index(0);
            }
        } else {
            self.set_mode(true);
            // Scroll the gallery to the image that was just viewed.
            let target = {
                let s = self.state.borrow();
                if Rc::ptr_eq(&s.files, &s.gallery_files) {
                    s.row_of.get(s.index).copied()
                } else {
                    None
                }
            };
            if let Some(r) = target {
                let weak = Rc::downgrade(&self.0);
                glib::idle_add_local_once(move || {
                    if let Some(i) = weak.upgrade() {
                        let _ = i
                            .list
                            .activate_action("list.scroll-to-item", Some(&r.to_variant()));
                    }
                });
            }
        }
    }

    // ---- viewer ----

    fn open_gallery_path(&self, p: &Path) {
        let idx = self.state.borrow().index_of.get(p).copied();
        if let Some(i) = idx {
            self.open_gallery_index(i);
        }
    }

    fn open_gallery_index(&self, i: usize) {
        {
            let mut s = self.state.borrow_mut();
            let g = s.gallery_files.clone();
            s.files = g;
        }
        self.set_mode(false);
        self.show_index(i);
    }

    fn open_file(&self, path: &Path) {
        let mut list = files::siblings(path);
        let idx = match list.iter().position(|p| p == path) {
            Some(i) => i,
            None => {
                list.push(path.to_path_buf());
                list.len() - 1
            }
        };
        self.state.borrow_mut().files = Rc::new(list);
        self.set_mode(false);
        self.show_index(idx);
    }

    fn show_index(&self, i: usize) {
        let (path, gen) = {
            let mut s = self.state.borrow_mut();
            if i >= s.files.len() {
                return;
            }
            s.index = i;
            s.load_gen += 1;
            (s.files[i].clone(), s.load_gen)
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.win.set_title(Some(&name));

        // Decode off the main thread so big files never freeze the window.
        let weak = Rc::downgrade(&self.0);
        glib::spawn_future_local(async move {
            let res = gio::spawn_blocking(move || thumbs::decode(&path, None)).await;
            let Some(inner) = weak.upgrade() else { return };
            let ui = Ui(inner);
            if ui.state.borrow().load_gen != gen {
                return; // a newer image was requested meanwhile
            }
            match res {
                Ok(Some(d)) => {
                    {
                        let mut s = ui.state.borrow_mut();
                        s.zoom = None;
                        s.pending_scroll = None;
                    }
                    ui.picture.set_paintable(Some(&d.into_texture()));
                    ui.apply_zoom();
                }
                _ => {
                    ui.picture.set_paintable(gdk::Paintable::NONE);
                    ui.win.set_title(Some(&format!("Couldn't open {name}")));
                }
            }
        });
    }

    fn step(&self, d: isize) {
        let (n, i) = {
            let s = self.state.borrow();
            (s.files.len(), s.index)
        };
        let j = i as isize + d;
        if j >= 0 && (j as usize) < n {
            self.show_index(j as usize);
        }
    }

    fn image_size(&self) -> (f64, f64) {
        match self.picture.paintable() {
            Some(p) => (p.intrinsic_width() as f64, p.intrinsic_height() as f64),
            None => (0.0, 0.0),
        }
    }

    /// The scale the fit mode currently shows (never above 1.0).
    fn fit_scale(&self) -> f64 {
        let (iw, ih) = self.image_size();
        if iw <= 0.0 || ih <= 0.0 {
            return 1.0;
        }
        let vw = self.scroller.width() as f64;
        let vh = self.scroller.height() as f64;
        (vw / iw).min(vh / ih).min(1.0)
    }

    fn current_scale(&self) -> f64 {
        let z = self.state.borrow().zoom;
        z.unwrap_or_else(|| self.fit_scale())
    }

    /// Ctrl+1: fit to window <-> actual size.
    fn toggle_zoom(&self) {
        self.toggle_zoom_at(None);
    }

    fn toggle_zoom_at(&self, anchor: Option<(f64, f64)>) {
        if self.state.borrow().zoom.is_some() {
            self.zoom_fit();
        } else {
            self.set_zoom_at(1.0, anchor);
        }
    }

    fn zoom_fit(&self) {
        {
            let mut s = self.state.borrow_mut();
            s.zoom = None;
            s.pending_scroll = None;
        }
        self.apply_zoom();
    }

    fn zoom_by(&self, factor: f64) {
        self.zoom_by_at(factor, None);
    }

    fn zoom_by_at(&self, factor: f64, anchor: Option<(f64, f64)>) {
        if self.state.borrow().gallery {
            return;
        }
        self.set_zoom_at(self.current_scale() * factor, anchor);
    }

    /// Zoom while keeping the image point under `anchor` (viewport pixels;
    /// the viewport centre when None) where it is, instead of drifting to
    /// the top-left corner.
    fn set_zoom_at(&self, z: f64, anchor: Option<(f64, f64)>) {
        let z = z.clamp(ZOOM_MIN, ZOOM_MAX);
        let (iw, ih) = self.image_size();
        if iw <= 0.0 || ih <= 0.0 {
            self.state.borrow_mut().zoom = Some(z);
            self.apply_zoom();
            return;
        }

        let hadj = self.scroller.hadjustment();
        let vadj = self.scroller.vadjustment();
        let pw = self.scroller.width() as f64;
        let ph = self.scroller.height() as f64;
        let (ax, ay) = anchor.unwrap_or((pw / 2.0, ph / 2.0));

        // Image coordinate under the anchor (unclamped so margins don't jump).
        let s0 = self.current_scale();
        let (iw0, ih0) = (iw * s0, ih * s0);
        let (cw0, ch0) = (iw0.max(pw), ih0.max(ph));
        let fx = (hadj.value() + ax - (cw0 - iw0) / 2.0) / iw0;
        let fy = (vadj.value() + ay - (ch0 - ih0) / 2.0) / ih0;

        let (iw1, ih1) = (iw * z, ih * z);
        let (cw1, ch1) = (iw1.max(pw), ih1.max(ph));
        let nx = (fx * iw1 + (cw1 - iw1) / 2.0 - ax).clamp(0.0, (cw1 - pw).max(0.0));
        let ny = (fy * ih1 + (ch1 - ih1) / 2.0 - ay).clamp(0.0, (ch1 - ph).max(0.0));

        {
            let mut s = self.state.borrow_mut();
            s.zoom = Some(z);
            s.pending_scroll = Some((nx, ny));
        }
        self.apply_zoom();

        // Apply immediately if bounds are already large enough; connect_changed
        // will re-apply once GTK finishes the new size allocation.
        hadj.set_upper(cw1);
        vadj.set_upper(ch1);
        hadj.set_value(nx);
        vadj.set_value(ny);
    }

    fn apply_zoom(&self) {
        let zoom = self.state.borrow().zoom;
        let (iw, ih) = self.image_size();
        match zoom {
            Some(z) if iw > 0.0 && ih > 0.0 => {
                // Pin exact size on the inner frame so Picture's natural size
                // can't override it, and use Contain so aspect ratio never distorts.
                self.picture.set_can_shrink(true);
                self.picture.set_content_fit(gtk::ContentFit::Contain);
                self.frame.set_hexpand(false);
                self.frame.set_vexpand(false);
                self.frame.set_halign(gtk::Align::Center);
                self.frame.set_valign(gtk::Align::Center);
                self.frame.set_size_request(
                    ((iw * z).round() as i32).max(1),
                    ((ih * z).round() as i32).max(1),
                );
                self.scroller
                    .set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
                self.scroller.set_cursor_from_name(Some("grab"));
                self.zoom_btn.set_icon_name("zoom-fit-best-symbolic");
                self.zoom_btn.set_tooltip_text(Some(&format!(
                    "Fit to window (Ctrl+1), now {}%",
                    (z * 100.0).round() as i32
                )));
            }
            _ => {
                // ScaleDown: never enlarge small images.
                self.frame.set_size_request(-1, -1);
                self.frame.set_hexpand(true);
                self.frame.set_vexpand(true);
                self.frame.set_halign(gtk::Align::Fill);
                self.frame.set_valign(gtk::Align::Fill);
                self.picture.set_can_shrink(true);
                self.picture.set_content_fit(gtk::ContentFit::ScaleDown);
                self.scroller
                    .set_policy(gtk::PolicyType::Never, gtk::PolicyType::Never);
                self.scroller.set_cursor_from_name(None);
                self.zoom_btn.set_icon_name("zoom-original-symbolic");
                self.zoom_btn.set_tooltip_text(Some("Actual size (Ctrl+1)"));
            }
        }
    }

    fn reload(&self) {
        let gallery = self.state.borrow().gallery;
        if gallery {
            self.reload_gallery();
        } else {
            let i = self.state.borrow().index;
            self.show_index(i);
        }
    }

    // ---- gallery ----

    fn reload_gallery(&self) {
        let (folders, gen) = {
            let mut s = self.state.borrow_mut();
            s.gallery_loaded = true;
            s.scan_gen += 1;
            (s.folders.clone(), s.scan_gen)
        };
        let weak = Rc::downgrade(&self.0);
        glib::spawn_future_local(async move {
            let res = gio::spawn_blocking(move || files::scan_folders(&folders)).await;
            let Some(inner) = weak.upgrade() else { return };
            let ui = Ui(inner);
            if ui.state.borrow().scan_gen != gen {
                return;
            }
            if let Ok(list) = res {
                ui.set_gallery(list);
            }
        });
    }

    fn set_gallery(&self, list: Vec<Entry>) {
        let empty = list.is_empty();
        self.state.borrow_mut().entries = list;
        self.gallery_stack
            .set_visible_child_name(if empty { "empty" } else { "grid" });
        self.resort();
    }

    /// Re-order the entries after a scan or a sort change, then rebuild rows.
    fn resort(&self) {
        {
            let mut s = self.state.borrow_mut();
            let p = s.prefs;
            files::order(&mut s.entries, p.key, p.desc, p.group);
            let paths: Vec<PathBuf> = s.entries.iter().map(|e| e.path.clone()).collect();
            s.index_of = paths
                .iter()
                .enumerate()
                .map(|(i, p)| (p.clone(), i))
                .collect();
            s.gallery_files = Rc::new(paths);
        }
        self.rebuild_rows(false);
    }

    /// Rebuild only the list rows (new column count or new order).
    fn rebuild_rows(&self, keep_scroll: bool) {
        let (rows, empty) = {
            let mut s = self.state.borrow_mut();
            if s.cols == 0 {
                return; // width not known yet; check_width calls us again
            }
            let (r, o) = build_rows(&s.entries, s.prefs, s.cols);
            s.row_of = o;
            (r, s.entries.is_empty())
        };
        let adj = self.grid_scroller.vadjustment();
        let frac = if keep_scroll && adj.upper() > 0.0 {
            adj.value() / adj.upper()
        } else {
            0.0
        };
        let refs: Vec<&str> = rows.iter().map(|s| s.as_str()).collect();
        self.store.splice(0, self.store.n_items(), &refs);
        self.gallery_stack
            .set_visible_child_name(if empty { "empty" } else { "grid" });
        if frac > 0.0 {
            // Keep roughly the same place in the gallery after a resize.
            glib::timeout_add_local_once(Duration::from_millis(60), move || {
                adj.set_value(frac * adj.upper());
            });
        }
    }

    fn check_width(&self, w: i32) {
        if w <= 0 {
            return;
        }
        let cols = ((w - 12) / CELL).clamp(1, MAX_COLS) as usize;
        let changed = {
            let mut s = self.state.borrow_mut();
            if s.cols != cols {
                s.cols = cols;
                true
            } else {
                false
            }
        };
        if changed {
            let keep = self.store.n_items() > 0;
            self.rebuild_rows(keep);
        }
    }

    // ---- sort and group ----

    fn set_sort_key(&self, k: SortKey) {
        {
            let mut s = self.state.borrow_mut();
            s.prefs.key = k;
            s.prefs.desc = k.default_desc();
        }
        self.prefs_changed();
    }

    fn set_sort_desc(&self, desc: bool) {
        self.state.borrow_mut().prefs.desc = desc;
        self.prefs_changed();
    }

    fn toggle_group(&self) {
        {
            let mut s = self.state.borrow_mut();
            s.prefs.group = !s.prefs.group;
        }
        self.prefs_changed();
    }

    fn prefs_changed(&self) {
        let p = self.state.borrow().prefs;
        if let Err(e) = files::save_prefs(&p) {
            eprintln!("Couldn't save view settings: {e}");
        }
        // The menu shows these states as radio and check marks.
        let states = [
            ("sort", p.key.as_str().to_variant()),
            ("order", (if p.desc { "desc" } else { "asc" }).to_variant()),
            ("group", p.group.to_variant()),
        ];
        for (name, v) in states {
            if let Some(a) = self
                .win
                .lookup_action(name)
                .and_then(|a| a.downcast::<gio::SimpleAction>().ok())
            {
                a.set_state(&v);
            }
        }
        self.resort();
    }

    // ---- dialogs ----

    fn choose_file(&self) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Images"));
        filter.add_mime_type("image/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title("Open image")
            .modal(true)
            .build();
        dialog.set_filters(Some(&filters));
        dialog.set_default_filter(Some(&filter));
        let weak = Rc::downgrade(&self.0);
        dialog.open(Some(&self.win), gio::Cancellable::NONE, move |res| {
            if let (Ok(f), Some(i)) = (res, weak.upgrade()) {
                if let Some(p) = f.path() {
                    Ui(i).open_file(&p);
                }
            }
        });
    }

    fn open_settings(&self) {
        let folders = self.state.borrow().folders.clone();
        let weak = Rc::downgrade(&self.0);
        let changed: settings::Changed = Rc::new(move |f: Vec<PathBuf>| {
            if let Some(i) = weak.upgrade() {
                let ui = Ui(i);
                ui.state.borrow_mut().folders = f;
                ui.reload_gallery();
            }
        });
        settings::show(self.win.upcast_ref::<gtk::Window>(), folders, changed);
    }
}

#[allow(deprecated)]
fn load_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_data(CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();

    app.connect_startup(|app| {
        load_css();
        app.set_accels_for_action("win.open", &["<Ctrl>O"]);
        app.set_accels_for_action("win.settings", &["<Ctrl>comma"]);
        app.set_accels_for_action("win.mode", &["<Ctrl>G"]);
        app.set_accels_for_action("win.zoom", &["<Ctrl>1"]);
        app.set_accels_for_action(
            "win.zoom-in",
            &["plus", "equal", "KP_Add", "<Ctrl>plus", "<Ctrl>equal"],
        );
        app.set_accels_for_action(
            "win.zoom-out",
            &["minus", "KP_Subtract", "<Ctrl>minus"],
        );
        app.set_accels_for_action("win.zoom-fit", &["<Ctrl>0"]);
        app.set_accels_for_action("win.reload", &["<Ctrl>R", "F5"]);
        app.set_accels_for_action("win.close", &["<Ctrl>W"]);
        app.set_accels_for_action("win.prev", &["Left", "Page_Up"]);
        app.set_accels_for_action("win.next", &["Right", "Page_Down", "space"]);
    });

    app.connect_activate(|app| {
        let ui = Ui::new(app);
        ui.win.present();
    });

    // File manager launches: one window per file, siblings for next/previous.
    app.connect_open(|app, list, _| {
        for f in list {
            if let Some(p) = f.path() {
                if p.is_file() {
                    let ui = Ui::new(app);
                    ui.open_file(&p);
                    ui.win.present();
                }
            }
        }
    });

    app.run()
}
