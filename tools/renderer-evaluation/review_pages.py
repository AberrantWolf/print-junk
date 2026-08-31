"""Render selected PDF pages with Poppler into a labeled visual comparison."""
import argparse
import pathlib
import subprocess
from PIL import Image, ImageDraw


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('output', type=pathlib.Path)
    parser.add_argument('--poppler', default='pdftoppm')
    parser.add_argument('pages', nargs='+', help='PDF_PATH:PAGE (one-based)')
    args = parser.parse_args()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    panels = []
    for index, value in enumerate(args.pages):
        pdf, page = value.rsplit(':', 1)
        prefix = args.output.parent / f'{args.output.stem}-{index}'
        subprocess.run([args.poppler, '-f', page, '-l', page, '-singlefile', '-r', '96', '-png', pdf, str(prefix)], check=True, capture_output=True)
        bitmap = Image.open(prefix.with_suffix('.png')).convert('RGB')
        panel = Image.new('RGB', (480, 720), '#ddd')
        bitmap.thumbnail((470, 675))
        panel.paste(bitmap, ((480 - bitmap.width) // 2, 35))
        ImageDraw.Draw(panel).text((8, 8), f'{pathlib.Path(pdf).stem} / {page}', fill='black')
        panels.append(panel)
    columns = min(4, len(panels))
    sheet = Image.new('RGB', (480 * columns, 720 * ((len(panels) + columns - 1) // columns)), 'white')
    for index, panel in enumerate(panels):
        sheet.paste(panel, (480 * (index % columns), 720 * (index // columns)))
    sheet.save(args.output)


if __name__ == '__main__':
    main()
