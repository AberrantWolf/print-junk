"""Evaluation-only adapter: accept job-local resources, never arbitrary URLs."""
import json
import os
import pathlib
import sys
import time
from urllib.parse import unquote, urlsplit
from weasyprint import HTML
from weasyprint.urls import URLFetcher
from weasyprint.text.fonts import FontConfiguration

source, destination = map(pathlib.Path, sys.argv[1:3])
root = source.resolve().parent
blocked = []


class JobFetcher(URLFetcher):
    def fetch(self, url, headers=None):
        parsed = urlsplit(url)
        if parsed.scheme == 'file' and not parsed.netloc:
            path = pathlib.Path(unquote(parsed.path)).resolve()
            if path.is_relative_to(root):
                return super().fetch(url, headers)
        blocked.append(url)
        raise ValueError('resource outside supplied job directory')


fonts = FontConfiguration()
for run in range(int(os.environ.get('PJ_REPEATS', '1'))):
    started = time.monotonic()
    HTML(filename=source, url_fetcher=JobFetcher(allowed_protocols={'file'})).write_pdf(
        destination, presentational_hints=True, font_config=fonts)
    print(json.dumps({'run': run, 'render_seconds': time.monotonic() - started,
                      'blocked_resources': len(blocked)}), flush=True)
