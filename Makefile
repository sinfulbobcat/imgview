.RECIPEPREFIX = >
PREFIX ?= /usr/local
APP := imgview
ID := dev.local.ImgView

.PHONY: all install uninstall clean

all:
> cargo build --release

install: all
> install -Dm755 target/release/$(APP) $(DESTDIR)$(PREFIX)/bin/$(APP)
> install -Dm644 data/$(ID).desktop $(DESTDIR)$(PREFIX)/share/applications/$(ID).desktop
> install -Dm644 data/$(ID).svg $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/$(ID).svg

uninstall:
> rm -f $(DESTDIR)$(PREFIX)/bin/$(APP)
> rm -f $(DESTDIR)$(PREFIX)/share/applications/$(ID).desktop
> rm -f $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/$(ID).svg

clean:
> cargo clean
