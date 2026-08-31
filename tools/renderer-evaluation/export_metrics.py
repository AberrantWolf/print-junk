"""Export only anonymous measurements; never book paths, text, images, or logs."""
import argparse
import json
import pathlib


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('evaluation_root', type=pathlib.Path)
    parser.add_argument('output', type=pathlib.Path)
    args = parser.parse_args()
    allowed = {'backend', 'case', 'seconds', 'exit', 'peak_process_tree_rss_mib',
               'stopped', 'pages', 'pdf_bytes', 'source_probes', 'missing_probes',
               'probe_match_percent', 'max_size_error_pt', 'named_destinations',
               'links', 'extracted_characters'}
    rows = []
    for backend in ('patched', 'upstream', 'weasyprint', 'chromium'):
        folder = 'weasy-hints-results' if backend == 'weasyprint' else 'qualified-results'
        report = json.loads((args.evaluation_root / folder / f'{backend}.json').read_text())
        for row in report['runs']:
            rows.append({key: value for key, value in row.items() if key in allowed})
    report = {
        'date': '2026-08-31', 'host': 'macOS ARM64',
        'versions': {'patched': 'Fulgur 0.40.0 checkpoint 8019b09 patch, release build',
                     'upstream': 'pyfulgur 0.40.0', 'weasyprint': '69.0, presentational_hints=True',
                     'chromium': 'Google Chrome 151.0.7922.175, Paged.js 0.4.3'},
        'scope': '18 standalone source documents from 9 EPUBs; 1 encrypted EPUB skipped; 8 synthetic cases. Not full-book or production acceptance.',
        'caveats': ['UTF-8 and named-entity oracle corrected before final scoring.',
                    'Text probes sample normalized text and are not completeness proofs.',
                    'Each timing is a fresh process with filesystem caches potentially warm.',
                    'RSS samples at 100ms can miss short jobs; Chromium sums shared pages across its process tree.',
                    'System font fallback is host-specific. Native Fulgur does not paint unsized chapter images in this raw harness.'],
        'runs': rows,
    }
    args.output.write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
