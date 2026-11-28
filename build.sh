#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

echo "==> Generating the runtime model list"
python3 scripts/gen_model_list.py
python3 scripts/gen_pose_list.py
python3 scripts/gen_extra_poses.py
# Animation samples are generated from the authored GLB clips with Blender.
# CI has no Blender, so use the committed web/src/generated_animations.rs there.
if [ -x "$HOME/.local/blender/blender" ] && [ "${SKIP_BLENDER:-0}" != "1" ]; then
  "$HOME/.local/blender/blender" -b --python scripts/gen_animation_data.py 2>/dev/null | tail -1
else
  echo "==> Blender unavailable — using committed generated_animations.rs"
fi

echo "==> Building Rust -> WASM (wasm-pack, web target)"
wasm-pack build web --target web --out-dir ../pkg --release

echo "==> Copying static shell into pkg/"
cp web/static/index.html web/static/style.css pkg/
cp web/static/robots.txt web/static/sitemap.xml pkg/
cp documentation.html pkg/ 2>/dev/null || true
rm -rf pkg/element_previews
cp -r element_previews pkg/ 2>/dev/null || true

# 3D vertical slice: the runtime fetches GLBs from /assets/models/*.glb.
rm -rf pkg/assets/models
mkdir -p pkg/assets/models
cp assets/models/*.glb pkg/assets/models/
mkdir -p pkg/assets/models/skinned
cp assets/models/skinned/*.glb pkg/assets/models/skinned/

# Cache-bust: stamp the JS + WASM URLs with the commit SHA so a fresh GitHub
# Pages deploy is never served from a stale browser/CDN cache. The base-named
# files still exist, so any cached older index.html gracefully loads the new
# module instead of 404-ing.
SHA=$(git rev-parse --short HEAD 2>/dev/null || echo "dev")
sed -i -E "s#(wasm_game\.js)(\?v=[^\"']*)?#\1?v=$SHA#g" pkg/index.html
sed -i -E "s#(wasm_game_bg\.wasm)(\?v=[^\"']*)?#\1?v=$SHA#g" pkg/wasm_game.js

echo "==> Done. Serve with: python3 -m http.server 8000 -d pkg"
echo "    Docs:    http://localhost:8000/documentation.html"