mod files;
mod settings;
mod thumbs;

use gtk::{gdk, gio, glib, pango, prelude::*};
use std::cell::RefCell;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use thumbs::Thumbs;

const APP_ID: &str = "dev.local.ImgView";
const TITLE: &str = "Image viewer";
const THUMB: i32 = 176;

// Theme-derived only: translucent tints of the text colour, no fixed colours.
const CSS: &str = "
.tile-thumb { background-color: alpha(currentColor, 0.07); border-radius: 10px; }
.tile-dir { font-size: 0.8em; opacity: 0.6; }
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
    gallery_files: Rc<Vec<PathBuf>>,
    folders: Vec<PathBuf>,
    gallery: bool,
    actual: bool,
    gallery_loaded: bool,
    load_gen: u64,
    scan_gen: u64,
}

struct Inner {
    win: gtk::ApplicationWindow,
    stack: gtk::Stack,
    gallery_stack: gtk::Stack,
    scroller: gtk::ScrolledWindow,
    picture: gtk::Picture,
    grid: gtk::GridView,
    store: gtk::StringList,
    selection: gtk::SingleSelection,
    mode_btn: gtk::Button,
    zoom_btn: gtk::Button,
    prev_btn: gtk::Button,
    next_btn: gtk::Button,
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

fn tile_parts(item: &gtk::ListItem) -> Option<(gtk::Widget, gtk::Picture, gtk::Label, gtk::Label)> {
    let col = item.child()?;
    let frame = col.first_child()?;
    let pic = find_picture(&frame)?;
    let name = frame.next_sibling()?.downcast::<gtk::Label>().ok()?;
    let dir = name.next_sibling()?.downcast::<gtk::Label>().ok()?;
    Some((col, pic, name, dir))
}

fn item_path(item: &gtk::ListItem) -> Option<PathBuf> {
    let obj = item.item().and_downcast::<gtk::StringObject>()?;
    Some(PathBuf::from(obj.string().as_str()))
}

fn make_factory(thumbs: Rc<Thumbs>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();

    factory.connect_setup(|_, obj| {
        let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let pic = gtk::Picture::new();
        pic.set_content_fit(gtk::ContentFit::Contain);
        // The scrolled window pins the natural size to THUMB, so wide or tall
        // textures cannot stretch the grid cells.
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
        col.append(&frame);
        col.append(&name);
        col.append(&dir);
        item.set_child(Some(&col));
    });

    let t = thumbs.clone();
    factory.connect_bind(move |_, obj| {
        let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some((col, pic, name, dir)), Some(path)) = (tile_parts(item), item_path(item)) else {
            return;
        };
        name.set_text(
            &path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        dir.set_text(
            &path
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        col.set_tooltip_text(Some(&path.to_string_lossy()));
        t.request(&path, &pic);
    });

    factory.connect_unbind(move |_, obj| {
        let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        if let (Some((_, pic, _, _)), Some(path)) = (tile_parts(item), item_path(item)) {
            thumbs.release(&path, &pic);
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

        let mode_btn = icon_button("view-grid-symbolic", "Gallery (Ctrl+G)", "win.mode");
        let settings_btn = icon_button(
            "preferences-system-symbolic",
            "Settings (Ctrl+,)",
            "win.settings",
        );
        let zoom_btn = icon_button("zoom-original-symbolic", "Actual size (Ctrl+1)", "win.zoom");
        header.pack_end(&mode_btn);
        header.pack_end(&settings_btn);
        header.pack_end(&zoom_btn);

        // Viewer page.
        let picture = gtk::Picture::new();
        let scroller = gtk::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&picture)
            .build();

        // Gallery page.
        let store = gtk::StringList::new(&[]);
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        let grid = gtk::GridView::new(Some(selection.clone()), Some(make_factory(thumbs)));
        grid.set_max_columns(16);
        grid.set_single_click_activate(false);
        let grid_scroller = gtk::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&grid)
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
            gallery: true,
            ..State::default()
        };

        let ui = Ui(Rc::new(Inner {
            win,
            stack,
            gallery_stack,
            scroller,
            picture,
            grid,
            store,
            selection,
            mode_btn,
            zoom_btn,
            prev_btn,
            next_btn,
            prev_a,
            next_a,
            state: RefCell::new(state),
        }));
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

    fn wire(&self) {
        self.action("open", |u| u.choose_file());
        self.action("settings", |u| u.open_settings());
        self.action("mode", |u| u.toggle_mode());
        self.action("zoom", |u| u.toggle_zoom());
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

        // Double-click in the viewer toggles fit and actual size.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&self.0);
        click.connect_pressed(move |_, n, _, _| {
            if n == 2 {
                if let Some(i) = weak.upgrade() {
                    Ui(i).toggle_zoom();
                }
            }
        });
        self.scroller.add_controller(click);

        // Double-click or Enter on a tile opens it in the viewer.
        let weak = Rc::downgrade(&self.0);
        self.grid.connect_activate(move |_, pos| {
            if let Some(i) = weak.upgrade() {
                Ui(i).open_gallery_index(pos as usize);
            }
        });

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
            let pos = self.selection.selected() as usize;
            let n = self.state.borrow().gallery_files.len();
            if pos < n {
                self.open_gallery_index(pos);
            } else if !self.state.borrow().files.is_empty() {
                self.set_mode(false);
            }
        } else {
            self.set_mode(true);
            // Keep the gallery selection on the image just viewed.
            let (same, idx) = {
                let s = self.state.borrow();
                (Rc::ptr_eq(&s.files, &s.gallery_files), s.index as u32)
            };
            if same {
                self.selection.set_selected(idx);
                let _ = self
                    .grid
                    .activate_action("list.scroll-to-item", Some(&idx.to_variant()));
            }
        }
    }

    // ---- viewer ----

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
                Ok(Some(d)) => ui.picture.set_paintable(Some(&d.into_texture())),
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

    fn toggle_zoom(&self) {
        {
            let mut s = self.state.borrow_mut();
            s.actual = !s.actual;
        }
        self.apply_zoom();
    }

    fn apply_zoom(&self) {
        let actual = self.state.borrow().actual;
        self.picture.set_can_shrink(!actual);
        // ScaleDown: never enlarge small images.
        self.picture.set_content_fit(if actual {
            gtk::ContentFit::Fill
        } else {
            gtk::ContentFit::ScaleDown
        });
        let align = if actual {
            gtk::Align::Center
        } else {
            gtk::Align::Fill
        };
        self.picture.set_halign(align);
        self.picture.set_valign(align);
        let policy = if actual {
            gtk::PolicyType::Automatic
        } else {
            gtk::PolicyType::Never
        };
        self.scroller.set_policy(policy, policy);
        if actual {
            self.zoom_btn.set_icon_name("zoom-fit-best-symbolic");
            self.zoom_btn.set_tooltip_text(Some("Fit to window (Ctrl+1)"));
        } else {
            self.zoom_btn.set_icon_name("zoom-original-symbolic");
            self.zoom_btn.set_tooltip_text(Some("Actual size (Ctrl+1)"));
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

    fn set_gallery(&self, list: Vec<PathBuf>) {
        let strs: Vec<String> = list
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let refs: Vec<&str> = strs.iter().map(|s| s.as_str()).collect();
        self.store.splice(0, self.store.n_items(), &refs);
        let empty = list.is_empty();
        self.state.borrow_mut().gallery_files = Rc::new(list);
        self.gallery_stack
            .set_visible_child_name(if empty { "empty" } else { "grid" });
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
