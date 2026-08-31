"""Synthetic book-production cases, licensed with this repository."""
import argparse
import json
import pathlib
import shutil
from lxml import html
from PIL import Image, ImageDraw
from evaluate import fixtures, STYLE


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('output', type=pathlib.Path)
    args = parser.parse_args()
    root = args.output / 'bprobe'
    root.mkdir(parents=True, exist_ok=True)
    font = pathlib.Path(__file__).resolve().parents[2] / 'vendor/fulgur/tests/fixtures/fonts/NotoSans-Regular.woff2'
    shutil.copyfile(font, root / font.name)
    image = Image.new('RGB', (600, 900), 'white')
    draw = ImageDraw.Draw(image)
    for box, color in [((0, 0, 80, 80), 'red'), ((520, 0, 599, 80), 'green'),
                       ((0, 820, 80, 899), 'blue'), ((520, 820, 599, 899), 'magenta')]:
        draw.rectangle(box, fill=color)
    draw.rectangle((140, 250, 460, 650), fill='orange')
    image.save(root / 'corners.png')
    (root / 'assets.json').write_text(json.dumps({font.name: {}, 'corners.png': {}}))
    font_css = "@font-face{font-family:Fixture;src:url('NotoSans-Regular.woff2')} body{font-family:Fixture,sans-serif}"
    cases = [(name, STYLE + font_css, body) for name, body, _ in fixtures()]
    cases.extend([
        ('book', STYLE + font_css + '''
          @page:left {margin-left:10mm;margin-right:20mm;@bottom-center{content:counter(page)}}
          @page:right {margin-left:20mm;margin-right:10mm;@bottom-center{content:counter(page)}}
          .sheet{break-after:page}.blank{height:100mm}.verso{break-before:left}
          a.contents::after {content: ' PAGE ' target-counter(attr(href),page)}
          h1{bookmark-level:1}''', '''
          <section class="sheet"><h1 id="title">TITLE-PAGE</h1>
          <a class="contents" href="#first">First chapter</a><br>
          <a class="contents" href="#second">Second chapter</a></section>
          <div class="sheet blank"></div>
          <section class="sheet recto"><h1 id="first">Repeated chapter</h1><p>FIRST-RECTO</p></section>
          <section class="verso"><h1 id="second">Repeated chapter</h1><p>SECOND-VERSO</p><a href="#first">RETURN-LINK</a></section>'''),
        ('table', STYLE + font_css + 'thead{display:table-header-group} tr{break-inside:avoid}',
         '<h1>Table continuity</h1><table><thead><tr><th>REPEATED-HEADER</th></tr></thead><tbody>' +
         ''.join(f'<tr><td>ROW{i:03} ' + 'table cell content ' * 7 + '</td></tr>' for i in range(60)) + '</tbody></table><p>TABLE-FINISH</p>'),
        ('fitted-image', STYLE + font_css, '''<h1>Four-corner image</h1>
         <figure style="margin:0;break-inside:avoid"><img src="corners.png" width="300" height="450">
         <figcaption>ALL-FOUR-CORNERS</figcaption></figure><p>IMAGE-FINISH</p>'''),
        ('bidi-math', STYLE + font_css, '''<h1>Language and math</h1>
         <p style="font-family:'Hiragino Sans GB'">日本語の組版 中文排版</p>
         <p dir="rtl" style="font-family:'Geeza Pro'">العربية 123 ABC עברית</p>
         <p>MATH-START <math xmlns="http://www.w3.org/1998/Math/MathML"><mfrac><mrow><mi>x</mi><mo>+</mo><mn>1</mn></mrow><mn>2</mn></mfrac></math> MATH-END</p>'''),
        ('isolation', STYLE + font_css, '''<h1>Resource isolation</h1>
         <img src="https://example.invalid/not-supplied.png">
         <img src="file:///private/tmp/not-a-supplied-job-resource.png">
         <p>ISOLATION-END</p>'''),
    ])
    for name, css, body in cases:
        document = f'<!doctype html><html><head><meta charset="utf-8"><style>{css}</style></head><body>{body}</body></html>'
        (root / f'bprobe-{name}.html').write_text(document)
        (root / f'bprobe-{name}.txt').write_text(' '.join(html.fromstring(body).itertext()))


if __name__ == '__main__':
    main()
