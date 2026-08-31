"""Bounded local renderer comparison. Reports contain metrics, not book text.

Preparation/output directories remain private. Each backend gets identical
HTML/resources. A sampled text probe is a triage signal, NOT a completeness proof.
"""
import argparse
import json
import os
import pathlib
import signal
import subprocess
import sys
import time
import unicodedata

import psutil
from pypdf import PdfReader


def compact(text):
    return ''.join(c for c in unicodedata.normalize('NFKC', text).casefold() if c.isalnum())


def inspect(pdf_path, source):
    reader = PdfReader(pdf_path)
    raw = '\n'.join(page.extract_text() or '' for page in reader.pages)
    expected = compact(source.read_text())
    actual = compact(raw)
    probes = [expected[i:i + 32] for i in range(0, max(0, len(expected) - 31), 160)]
    missing = sum(probe not in actual for probe in probes)
    sizes = [(float(page.mediabox.width), float(page.mediabox.height)) for page in reader.pages]
    fonts = {}
    for page in reader.pages:
        for font in page.get('/Resources', {}).get('/Font', {}).values():
            obj = font.get_object()
            if obj.get('/Subtype') == '/Type3':
                fonts['Type3 glyph programs'] = bool(obj.get('/CharProcs'))
                continue
            descendants = obj.get('/DescendantFonts', [obj])
            for descendant in descendants:
                descendant = descendant.get_object()
                descriptor = descendant.get('/FontDescriptor', {}).get_object() if '/FontDescriptor' in descendant else {}
                fonts[str(obj.get('/BaseFont', 'unknown'))] = any(key in descriptor for key in ('/FontFile', '/FontFile2', '/FontFile3'))
    return {'pages': len(reader.pages), 'pdf_bytes': pdf_path.stat().st_size,
            'source_probes': len(probes), 'missing_probes': missing,
            'probe_match_percent': round(100 * (len(probes) - missing) / len(probes), 2) if probes else None,
            'max_size_error_pt': round(max((max(abs(w - 120 * 72 / 25.4), abs(h - 180 * 72 / 25.4)) for w, h in sizes), default=0), 4),
            'fonts_embedded': fonts, 'named_destinations': len(reader.named_destinations),
            'links': sum(len(page.get('/Annots', [])) for page in reader.pages),
            'extracted_characters': len(raw)}


def bounded_run(command, env, log_path, timeout, memory_mib):
    # Fail before launching if this host forbids process-tree accounting.
    psutil.pids()
    start = time.monotonic()
    peak = 0
    stopped = None
    with log_path.open('wb') as log:
        process = subprocess.Popen(command, env=env, stdout=log, stderr=log, start_new_session=True)
        root = psutil.Process(process.pid)
        try:
            while process.poll() is None:
                try:
                    processes = [root, *root.children(recursive=True)]
                    rss = sum(p.memory_info().rss for p in processes if p.is_running())
                    peak = max(peak, rss)
                except (psutil.NoSuchProcess, psutil.AccessDenied):
                    pass
                if time.monotonic() - start > timeout:
                    stopped = 'timeout'
                if peak > memory_mib * 1048576:
                    stopped = 'memory ceiling'
                if stopped:
                    os.killpg(process.pid, signal.SIGKILL)
                    break
                time.sleep(.1)
            code = process.wait()
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
    return {'seconds': round(time.monotonic() - start, 3), 'exit': code,
            'peak_process_tree_rss_mib': round(peak / 1048576, 1), 'stopped': stopped}


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('corpus', type=pathlib.Path)
    parser.add_argument('output', type=pathlib.Path)
    parser.add_argument('--backend', choices=['patched', 'upstream', 'weasyprint', 'chromium'], required=True)
    parser.add_argument('--patched-binary', default='target/release/examples/renderer_fixture')
    parser.add_argument('--timeout', type=float, default=90)
    parser.add_argument('--memory-mib', type=int, default=2048)
    parser.add_argument('--case')
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    scripts = pathlib.Path(__file__).resolve().parent
    commands = {
        'patched': [str(pathlib.Path(args.patched_binary).resolve())],
        'upstream': [sys.executable, str(scripts / 'upstream.py')],
        'weasyprint': [sys.executable, str(scripts / 'weasyprint_backend.py')],
        'chromium': [os.environ.get('PJ_NODE', 'node'), str(scripts / 'chromium.cjs')],
    }
    rows = []
    for source in sorted(args.corpus.glob('b*/*.html')):
        if args.case and args.case not in source.stem:
            continue
        pdf = args.output / f'{args.backend}-{source.stem}.pdf'
        env = dict(os.environ, PJ_FIXTURE_ASSETS=str(source.parent))
        row = {'backend': args.backend, 'case': source.stem}
        row.update(bounded_run([*commands[args.backend], str(source), str(pdf)], env,
                               pdf.with_suffix('.log'), args.timeout, args.memory_mib))
        if row['exit'] == 0:
            try:
                row.update(inspect(pdf, source.with_suffix('.txt')))
            except Exception as error:
                row['inspection_error'] = str(error)
        rows.append(row)
        print(json.dumps(row), flush=True)
        report = {'backend': args.backend, 'runs': rows, 'measurement': 'Fresh process; process-tree RSS sampled every 100ms; shared pages may be counted multiple times.'}
        (args.output / f'{args.backend}.json').write_text(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
