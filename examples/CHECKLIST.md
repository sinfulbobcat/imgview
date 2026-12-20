# Visual check

Generate test images (needs ImageMagick):

    for d in alpha beta gamma; do
      mkdir -p /tmp/imgtest/$d
      for i in $(seq 1 400); do
        magick -size $((300 + RANDOM % 700))x$((300 + RANDOM % 700)) plasma: /tmp/imgtest/$d/img$i.jpg
      done
    done
    magick -size 6000x4000 plasma: /tmp/imgtest/big.jpg
    magick -size 64x64 xc:none -fill red -draw "circle 32,32 32,4" /tmp/imgtest/alpha.png

Then add `/tmp/imgtest` in settings (Ctrl+,) and check:

1. Gallery: each folder has a header (name, path, count) with a thin rule under it; tiles are uniform squares and `img2` comes before `img10`.
1a. Sort menu: Name, Date modified and Size reorder images inside each folder; the second caption line shows the date or size. Turn off Group by folder and the headers disappear and all images sort together, with the folder name in the caption.
2. Fast scroll: stays smooth, tiles fill in newest first, no stripes of stale images.
3. Click a tile: viewer opens that image, arrows step through the whole gallery.
4. `imgview /tmp/imgtest/big.jpg`: opens at once, arrows step through that folder only.
5. Zoom: + and - step by 25%, Ctrl+wheel zooms, pinch works on a touchpad, Ctrl+0 returns to fit, and the zoom button tooltip shows the percentage. Then Ctrl+1 and double-click: actual size scrolls, fit never enlarges `alpha.png`.
6. Ctrl+G: back to the gallery with the viewed image selected.
7. Switch the GTK theme light and dark: tiles tint follows the text colour.
8. Shrink the window to about 420px wide: grid reflows, nothing clips.
