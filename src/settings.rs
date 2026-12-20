use crate::files;
use gtk::{gio, pango, prelude::*};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub type Changed = Rc<dyn Fn(Vec<PathBuf>)>;
type Folders = Rc<RefCell<Vec<PathBuf>>>;

/// Changes apply and persist immediately, so there is no Save button.
pub fn show(parent: &gtk::Window, folders: Vec<PathBuf>, changed: Changed) {
    let win = gtk::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title("Settings")
        .default_width(480)
        .default_height(360)
        .build();
    let state: Folders = Rc::new(RefCell::new(folders));

    let heading = gtk::Label::new(None);
    heading.set_markup("<span weight=\"bold\">Gallery folders</span>");
    heading.set_xalign(0.0);
    let hint = gtk::Label::new(Some(
        "Images in these folders and their subfolders appear in the gallery.",
    ));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("tile-dir");

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    let none = gtk::Label::new(Some("No folders added"));
    none.add_css_class("tile-dir");
    none.set_margin_top(24);
    none.set_margin_bottom(24);
    list.set_placeholder(Some(&none));

    let scroller = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .child(&list)
        .build();

    let add = gtk::Button::with_label("Add folder");
    add.set_halign(gtk::Align::Start);
    {
        let win_w = win.downgrade();
        let state = state.clone();
        let changed = changed.clone();
        let list_w = list.downgrade();
        add.connect_clicked(move |_| {
            let Some(win) = win_w.upgrade() else { return };
            let dialog = gtk::FileDialog::builder()
                .title("Add folder")
                .modal(true)
                .build();
            let state = state.clone();
            let changed = changed.clone();
            let list_w = list_w.clone();
            dialog.select_folder(Some(&win), gio::Cancellable::NONE, move |res| {
                let Ok(file) = res else { return };
                let Some(p) = file.path() else { return };
                {
                    let mut s = state.borrow_mut();
                    if s.contains(&p) {
                        return;
                    }
                    s.push(p);
                    s.sort();
                }
                commit(&state, &changed);
                if let Some(l) = list_w.upgrade() {
                    rebuild(&l, &state, &changed);
                }
            });
        });
    }

    let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(14);
    root.set_margin_end(14);
    root.append(&heading);
    root.append(&hint);
    root.append(&scroller);
    root.append(&add);
    win.set_child(Some(&root));

    rebuild(&list, &state, &changed);
    win.present();
}

fn commit(state: &Folders, changed: &Changed) {
    let folders = state.borrow().clone();
    if let Err(e) = files::save_folders(&folders) {
        eprintln!("Couldn't save folders: {e}");
    }
    changed(folders);
}

fn rebuild(list: &gtk::ListBox, state: &Folders, changed: &Changed) {
    while let Some(c) = list.first_child() {
        list.remove(&c);
    }
    let items = state.borrow().clone();
    for (i, p) in items.iter().enumerate() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_margin_top(6);
        row.set_margin_bottom(6);
        row.set_margin_start(8);
        row.set_margin_end(8);

        let label = gtk::Label::new(Some(&p.to_string_lossy()));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(pango::EllipsizeMode::Middle);
        label.set_max_width_chars(1);

        let rm = gtk::Button::from_icon_name("list-remove-symbolic");
        rm.add_css_class("flat");
        rm.set_tooltip_text(Some("Remove folder"));

        let list_w = list.downgrade();
        let state = state.clone();
        let changed = changed.clone();
        rm.connect_clicked(move |_| {
            {
                let mut s = state.borrow_mut();
                if i < s.len() {
                    s.remove(i);
                }
            }
            commit(&state, &changed);
            if let Some(l) = list_w.upgrade() {
                rebuild(&l, &state, &changed);
            }
        });

        row.append(&label);
        row.append(&rm);
        list.append(&row);
    }
}
