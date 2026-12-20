# imgview

A small, fast GTK4 image viewer with a folder gallery. Follows your GTK theme.

## Features

- Opens images from the file manager, the command line, the Open dialog or drag and drop
- Next and previous through the images in the same folder
- Gallery of every folder you add in settings, grouped by folder and sorted naturally (img2 before img10)
- Thumbnails decode on background threads, newest request first, with a bounded memory cache
- Full-size images decode off the main thread

## Shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+O | Open image |
| Ctrl+G | Switch between gallery and viewer |
| Left / Right, Page Up / Page Down, Space | Previous / next image |
| Ctrl+1 or double-click | Toggle fit and actual size |
| Ctrl+, | Settings (gallery folders) |
| Ctrl+R / F5 | Reload gallery or current image |
| Ctrl+W | Close window |

## Install

Arch / CachyOS:

    sudo pacman -S --needed gtk4 rust base-devel pkgconf librsvg webp-pixbuf-loader libavif
    make
    sudo make install

Debian / Ubuntu: `sudo apt install libgtk-4-dev build-essential pkg-config librsvg2-common webp-pixbuf-loader`

Fedora: `sudo dnf install gtk4-devel gcc pkgconf-pkg-config librsvg2 webp-pixbuf-loader`

## Usage

    imgview                 # gallery
    imgview photo.jpg ...   # one window per file

Gallery folders are stored in `~/.config/imgview/folders.txt`.

## Licence

MIT
