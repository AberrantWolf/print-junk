"""Evaluation adapter for the unpatched upstream pyfulgur 0.40.0 wheel."""
import pathlib
import sys
import json
from pyfulgur import AssetBundle, EngineBuilder, Margin, PageSize

root = pathlib.Path(sys.argv[1]).resolve().parent
assets = AssetBundle()
if (root / 'assets.json').exists():
    for name in json.loads((root / 'assets.json').read_text()):
        if pathlib.Path(name).name != name:
            raise ValueError('asset manifest name must be a basename')
        if pathlib.Path(name).suffix in ('.woff2', '.ttf', '.otf'):
            assets.add_font_file(str(root / name))
        else:
            assets.add_image_file(name, str(root / name))
engine = (EngineBuilder().page_size(PageSize.custom(120, 180))
          .margin(Margin.uniform_mm(12)).bookmarks(True).assets(assets).build())
engine.render_html_to_file(pathlib.Path(sys.argv[1]).read_text(), sys.argv[2])
