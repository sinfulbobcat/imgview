#!/usr/bin/env bash
# Usage: ./setup-repo.sh <github-user> [repo-name]
# Run it inside the folder that holds the imgview files (flat or already
# structured). It arranges the layout, adds MIT licence, .gitignore, CI and
# release workflows, commits, and pushes to a new public GitHub repo.
set -euo pipefail

USER_NAME="${1:-}"
REPO="${2:-imgview}"
APP_ID="dev.local.ImgView"

if [ -z "$USER_NAME" ]; then
  echo "Usage: $0 <github-user> [repo-name]" >&2
  exit 1
fi
if [ ! -f Cargo.toml ]; then
  echo "Run this from the folder that contains Cargo.toml." >&2
  exit 1
fi

# ---- 1. layout: move flat files into place ---------------------------------
mkdir -p src data examples .github/workflows
for f in main.rs files.rs thumbs.rs settings.rs; do
  [ -f "$f" ] && mv -f "$f" src/
done
for f in "$APP_ID.svg" "$APP_ID.desktop"; do
  [ -f "$f" ] && mv -f "$f" data/
done
[ -f CHECKLIST.md ] && mv -f CHECKLIST.md examples/

for f in src/main.rs src/files.rs src/thumbs.rs src/settings.rs; do
  [ -f "$f" ] || { echo "Missing $f" >&2; exit 1; }
done

# ---- 2. recreate data files if the download lost them ----------------------
if [ ! -f "data/$APP_ID.desktop" ]; then
cat > "data/$APP_ID.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Image viewer
Comment=View images and browse folders as a gallery
Exec=imgview %F
Icon=dev.local.ImgView
Terminal=false
StartupNotify=true
Categories=Graphics;Viewer;GTK;
MimeType=image/jpeg;image/png;image/gif;image/webp;image/bmp;image/tiff;image/svg+xml;image/avif;image/x-icon;
EOF
fi

if [ ! -f "data/$APP_ID.svg" ]; then
cat > "data/$APP_ID.svg" <<'EOF'
<svg xmlns="http://www.w3.org/2000/svg" viewBox="14 16 96 96" width="96" height="96">
  <defs>
    <filter id="shadow" x="-20%" y="-20%" width="140%" height="140%">
      <feDropShadow dx="0" dy="3" stdDeviation="1.5" flood-color="#000" flood-opacity="0.3"/>
    </filter>
  </defs>
  <g filter="url(#shadow)">
    <path fill="#f3e9d2" d="M32 20H80L100 40V104a4 4 0 0 1-4 4H32a4 4 0 0 1-4-4V24a4 4 0 0 1 4-4Z"/>
    <path fill="#d9ccaa" d="M80 20V36a4 4 0 0 0 4 4H100Z"/>
  </g>
  <circle cx="46" cy="52" r="6" fill="#1e1e1e"/>
  <path d="M40 94L56 70L68 84L76 74L90 94" fill="none" stroke="#1e1e1e" stroke-width="7" stroke-linecap="round" stroke-linejoin="round"/>
</svg>
EOF
fi

# ---- 3. Cargo.lock (CI builds with --locked) -------------------------------
if [ ! -f Cargo.lock ]; then
  cargo generate-lockfile
fi

# ---- 4. licence, gitignore -------------------------------------------------
YEAR="$(date +%Y)"
cat > LICENSE <<EOF
MIT License

Copyright (c) $YEAR $USER_NAME

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
EOF

cat > .gitignore <<'EOF'
/target
*.tar.gz
*.sha256
EOF

# ---- 5. CI: build on every push and pull request ---------------------------
cat > .github/workflows/ci.yml <<'EOF'
name: CI

on:
  push:
    branches: [main]
  pull_request:

jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - name: Install GTK4 and pixbuf loaders
        run: |
          sudo apt-get update
          sudo apt-get install -y libgtk-4-dev pkg-config librsvg2-common

      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2

      - name: Build
        run: cargo build --release --locked

      - uses: actions/upload-artifact@v4
        with:
          name: imgview-linux-x86_64
          path: target/release/imgview
EOF

# ---- 6. Release: a v* tag builds a tarball and publishes it ---------------
cat > .github/workflows/release.yml <<'EOF'
name: Release

on:
  push:
    tags: ["v*"]

permissions:
  contents: write

jobs:
  release:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - name: Check tag matches Cargo.toml version
        run: |
          V="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
          if [ "v$V" != "$GITHUB_REF_NAME" ]; then
            echo "Tag $GITHUB_REF_NAME does not match Cargo.toml version $V" >&2
            exit 1
          fi
          echo "VERSION=$V" >> "$GITHUB_ENV"

      - name: Install GTK4
        run: |
          sudo apt-get update
          sudo apt-get install -y libgtk-4-dev pkg-config librsvg2-common

      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2

      - name: Build
        run: cargo build --release --locked

      - name: Package
        run: |
          NAME="imgview-${VERSION}-linux-x86_64"
          mkdir "$NAME"
          cp target/release/imgview Makefile README.md LICENSE "$NAME/"
          cp -r data "$NAME/"
          tar czf "$NAME.tar.gz" "$NAME"
          sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256"
          echo "ASSET=$NAME.tar.gz" >> "$GITHUB_ENV"

      - name: Publish
        env:
          GH_TOKEN: ${{ github.token }}
        run: |
          gh release create "$GITHUB_REF_NAME" \
            "$ASSET" "$ASSET.sha256" \
            --generate-notes --title "$GITHUB_REF_NAME"
EOF

# ---- 7. git: commit and push -----------------------------------------------
[ -d .git ] || git init -b main
git add -A
git commit -m "Initial commit" || echo "Nothing new to commit."

if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
  if git remote get-url origin >/dev/null 2>&1; then
    git push -u origin main
  else
    gh repo create "$USER_NAME/$REPO" --public --source=. --remote=origin --push \
      --description "Fast GTK4 image viewer with a folder gallery"
  fi
  echo
  echo "Pushed: https://github.com/$USER_NAME/$REPO"
  echo "CI is running: https://github.com/$USER_NAME/$REPO/actions"
else
  git remote get-url origin >/dev/null 2>&1 || \
    git remote add origin "git@github.com:$USER_NAME/$REPO.git"
  echo
  echo "GitHub CLI not found or not logged in."
  echo "1. Create an empty public repo named '$REPO' at https://github.com/new"
  echo "2. Then run: git push -u origin main"
fi

echo
echo "To publish a release:"
echo "  git tag v0.1.0 && git push origin v0.1.0"
