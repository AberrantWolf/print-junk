"""Evaluation adapter for the unpatched upstream pyfulgur 0.40.0 wheel."""
import pathlib
import sys
from pyfulgur import EngineBuilder, Margin, PageSize

engine = (EngineBuilder().page_size(PageSize.custom(120, 180))
          .margin(Margin.uniform_mm(12)).bookmarks(True).build())
engine.render_html_to_file(pathlib.Path(sys.argv[1]).read_text(), sys.argv[2])
