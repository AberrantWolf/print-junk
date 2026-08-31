"""Independent PDFMiner painted-object measurements, not resource existence checks."""
import argparse
import json
import pathlib
import re
import pdfplumber


def inspect(path):
    pages = []
    with pdfplumber.open(path) as document:
        for index, page in enumerate(document.pages, 1):
            chars = page.chars
            outside = lambda obj: obj['x0'] < -.5 or obj['x1'] > page.width + .5 or obj['top'] < -.5 or obj['bottom'] > page.height + .5
            text = page.extract_text() or ''
            pages.append({'page': index, 'characters': len(chars),
                          'off_page_characters': sum(outside(c) for c in chars),
                          'painted_images': len(page.images),
                          'off_page_images': sum(outside(i) for i in page.images),
                          'markers': re.findall(r'TOKEN\d{4}|ROW\d{3}|REPEATED-HEADER|FIRST-RECTO|SECOND-VERSO|TITLE-PAGE|MATH-START|MATH-END|ALL-FOUR-CORNERS|IMAGE-FINISH', text),
                          'body_min_x': min((c['x0'] for c in chars if 25 < c['top'] < page.height - 35), default=None)})
            page.close()
    return {'file': path.name, 'pages': pages,
            'off_page_characters': sum(p['off_page_characters'] for p in pages),
            'painted_images': sum(p['painted_images'] for p in pages),
            'off_page_images': sum(p['off_page_images'] for p in pages)}


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('directory', type=pathlib.Path)
    parser.add_argument('--pattern', default='*.pdf')
    args = parser.parse_args()
    for path in sorted(args.directory.glob(args.pattern)):
        report = inspect(path)
        path.with_suffix('.layout.json').write_text(json.dumps(report, indent=2))
        print(json.dumps({k: v for k, v in report.items() if k != 'pages'}), flush=True)


if __name__ == '__main__':
    main()
