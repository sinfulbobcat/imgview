use gtk::{gdk, glib, prelude::*};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;

/// Longest side of a decoded thumbnail. Tiles show at 176px, so this stays
/// sharp on 1.5x to 2x displays.
const DECODE: i32 = 288;
/// Textures kept in memory (about 300 KB each at most).
const CACHE_MAX: usize = 400;

/// Raw pixels decoded off the main thread. Plain data, so it is Send.
pub struct Decoded {
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
    data: Vec<u8>,
}

impl Decoded {
    pub fn into_texture(self) -> gdk::Texture {
        let fmt = if self.alpha {
            gdk::MemoryFormat::R8g8b8a8
        } else {
            gdk::MemoryFormat::R8g8b8
        };
        let bytes = glib::Bytes::from_owned(self.data);
        gdk::MemoryTexture::new(self.width, self.height, fmt, &bytes, self.stride).upcast()
    }
}

/// `max` = longest side for thumbnails, `None` decodes the full image.
pub fn decode(path: &Path, max: Option<i32>) -> Option<Decoded> {
    use gtk::gdk_pixbuf::Pixbuf;
    let pb = match max {
        Some(m) => Pixbuf::from_file_at_scale(path, m, m, true),
        None => Pixbuf::from_file(path),
    }
    .ok()?;
    let pb = pb.apply_embedded_orientation().unwrap_or(pb);
    Some(Decoded {
        width: pb.width(),
        height: pb.height(),
        stride: pb.rowstride() as usize,
        alpha: pb.has_alpha(),
        data: pb.read_pixel_bytes().to_vec(),
    })
}

struct Queue {
    stack: Mutex<Vec<PathBuf>>,
    cv: Condvar,
}

#[derive(Default)]
struct Cache {
    map: HashMap<PathBuf, gdk::Texture>,
    order: VecDeque<PathBuf>,
}

pub struct Thumbs {
    queue: Arc<Queue>,
    cache: RefCell<Cache>,
    waiting: RefCell<HashMap<PathBuf, Vec<glib::WeakRef<gtk::Picture>>>>,
    requested: RefCell<HashSet<PathBuf>>,
    failed: RefCell<HashSet<PathBuf>>,
}

impl Thumbs {
    pub fn new() -> Rc<Self> {
        let queue = Arc::new(Queue {
            stack: Mutex::new(Vec::new()),
            cv: Condvar::new(),
        });
        let (tx, rx) = mpsc::channel::<(PathBuf, Option<Decoded>)>();
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 4);
        for _ in 0..workers {
            let q = queue.clone();
            let tx = tx.clone();
            std::thread::spawn(move || loop {
                // Newest request first: what the user just scrolled to wins.
                let path = {
                    let mut s = q.stack.lock().unwrap();
                    loop {
                        if let Some(p) = s.pop() {
                            break p;
                        }
                        s = q.cv.wait(s).unwrap();
                    }
                };
                let d = decode(&path, Some(DECODE));
                if tx.send((path, d)).is_err() {
                    break;
                }
            });
        }

        let this = Rc::new(Self {
            queue,
            cache: RefCell::new(Cache::default()),
            waiting: RefCell::new(HashMap::new()),
            requested: RefCell::new(HashSet::new()),
            failed: RefCell::new(HashSet::new()),
        });

        let weak = Rc::downgrade(&this);
        glib::timeout_add_local(Duration::from_millis(40), move || {
            let Some(t) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            // Cap per tick so uploading textures never stalls scrolling.
            for _ in 0..16 {
                match rx.try_recv() {
                    Ok((p, d)) => t.finish(p, d),
                    Err(_) => break,
                }
            }
            glib::ControlFlow::Continue
        });
        this
    }

    fn finish(&self, path: PathBuf, d: Option<Decoded>) {
        self.requested.borrow_mut().remove(&path);
        let list = self.waiting.borrow_mut().remove(&path);
        let Some(d) = d else {
            self.failed.borrow_mut().insert(path);
            return;
        };
        let tex = d.into_texture();
        if let Some(list) = list {
            for w in list {
                if let Some(pic) = w.upgrade() {
                    pic.set_paintable(Some(&tex));
                }
            }
        }
        let mut c = self.cache.borrow_mut();
        if c.map.insert(path.clone(), tex).is_none() {
            c.order.push_back(path);
        }
        while c.order.len() > CACHE_MAX {
            if let Some(old) = c.order.pop_front() {
                c.map.remove(&old);
            }
        }
    }

    /// Called when a tile is bound: show the cached texture or queue a decode.
    pub fn request(&self, path: &Path, pic: &gtk::Picture) {
        if let Some(t) = self.cache.borrow().map.get(path) {
            pic.set_paintable(Some(t));
            return;
        }
        pic.set_paintable(gdk::Paintable::NONE);
        if self.failed.borrow().contains(path) {
            return;
        }
        self.waiting
            .borrow_mut()
            .entry(path.to_path_buf())
            .or_default()
            .push(pic.downgrade());
        if self.requested.borrow_mut().insert(path.to_path_buf()) {
            self.queue.stack.lock().unwrap().push(path.to_path_buf());
            self.queue.cv.notify_one();
        }
    }

    /// Called when a tile is recycled: drop its wait and any queued decode
    /// nobody needs any more.
    pub fn release(&self, path: &Path, pic: &gtk::Picture) {
        let mut w = self.waiting.borrow_mut();
        let empty = match w.get_mut(path) {
            Some(list) => {
                list.retain(|x| x.upgrade().map_or(false, |p| p != *pic));
                list.is_empty()
            }
            None => false,
        };
        if empty {
            w.remove(path);
            let mut s = self.queue.stack.lock().unwrap();
            let before = s.len();
            s.retain(|p| p.as_path() != path);
            if s.len() != before {
                self.requested.borrow_mut().remove(path);
            }
        }
    }
}
