"""Prepare local-only standalone EPUB chapters without publisher compatibility edits.

Never commit the output directory: it contains licensed book content. This is
a backend probe, not the application's EPUB importer or whole-book assembler.
Resources are flattened into a supplied directory; remote resources fail closed.
"""
import argparse
import hashlib
import json
import pathlib
import posixpath
from urllib.parse import unquote, urlsplit
from zipfile import ZipFile

from lxml import etree, html as html_parser
import tinycss2

GEOMETRY = '@page {size:120mm 180mm!important; margin:12mm!important} body {margin:0} '
PARSER = etree.XMLParser(resolve_entities=False, no_network=True, recover=False)


def local_name(element):
    return etree.QName(element).localname if isinstance(element.tag, str) else ''


class Package:
    def __init__(self, archive, output):
        self.archive = archive
        self.output = output
        self.assets = {}
        self.blocked = set()

    def read(self, name):
        info = self.archive.getinfo(name)
        if info.file_size > 64 * 1024 * 1024:
            raise ValueError('resource exceeds inventory limit')
        return self.archive.read(info)

    def resolve(self, reference, base):
        url = urlsplit(reference)
        if url.scheme or url.netloc:
            self.blocked.add(reference)
            return None
        path = posixpath.normpath(posixpath.join(posixpath.dirname(base), unquote(url.path)))
        if path.startswith('../') or path.startswith('/'):
            raise ValueError('resource escapes package')
        return path

    def resource(self, reference, base):
        if reference.startswith('#'):
            return reference
        path = self.resolve(reference, base)
        if path is None:
            return 'blocked-resource'
        data = self.read(path)
        name = hashlib.sha256(data).hexdigest() + pathlib.Path(path).suffix.lower()
        if name not in self.assets:
            (self.output / name).write_bytes(data)
            self.assets[name] = {'bytes': len(data), 'package_path': path}
        return name

    def css_tokens(self, tokens, base):
        for token in tokens:
            if token.type == 'url':
                token.value = self.resource(token.value, base)
                token.representation = 'url(' + json.dumps(token.value) + ')'
            elif token.type == 'function' and token.lower_name == 'url':
                raw = tinycss2.serialize(token.arguments).strip().strip('\"\'')
                token.arguments = tinycss2.parse_component_value_list(json.dumps(self.resource(raw, base)))
            elif token.type == 'function':
                self.css_tokens(token.arguments, base)
            elif hasattr(token, 'content'):
                self.css_tokens(token.content, base)

    def css(self, source, base, ancestors=()):
        if base in ancestors or len(ancestors) > 12:
            raise ValueError('cyclic/deep CSS import')
        output = []
        for rule in tinycss2.parse_stylesheet(source, skip_comments=False):
            if rule.type == 'at-rule' and rule.lower_at_keyword == 'import':
                tokens = [t for t in rule.prelude if t.type != 'whitespace']
                first = tokens[0]
                reference = first.value if first.type in ('string', 'url') else tinycss2.serialize(first.arguments).strip().strip('\"\'')
                target = self.resolve(reference, base)
                if target:
                    nested = self.css(self.read(target).decode('utf-8-sig'), target, (*ancestors, base))
                    media = tinycss2.serialize(tokens[1:]).strip()
                    output.append(f'@media {media} {{{nested}}}' if media else nested)
                continue
            if hasattr(rule, 'prelude'):
                self.css_tokens(rule.prelude, base)
            if getattr(rule, 'content', None) is not None:
                self.css_tokens(rule.content, base)
            if rule.type != 'error':
                output.append(tinycss2.serialize([rule]))
        return ''.join(output)

    def prepare(self, path):
        root = etree.fromstring(self.read(path), PARSER)
        head = next(e for e in root.iter() if local_name(e) == 'head')
        body = next(e for e in root.iter() if local_name(e) == 'body')
        for node in list(root.iter()):
            tag = local_name(node)
            if tag in ('script', 'iframe', 'object', 'embed', 'base'):
                raise ValueError(f'active/embedded content requires a separate fixture: {tag}')
            if tag == 'link' and node.get('rel') == 'stylesheet':
                target = self.resolve(node.get('href'), path)
                node.tag = 'style'
                node.attrib.clear()
                node.text = self.css(self.read(target).decode('utf-8-sig'), target) if target else ''
            elif tag == 'style' and node.text:
                node.text = self.css(node.text, path)
            for key, value in list(node.attrib.items()):
                attr = etree.QName(key).localname
                if attr.startswith('on'):
                    del node.attrib[key]
                elif attr in ('src', 'poster') or (tag == 'image' and attr == 'href'):
                    if tag == 'image' and key.startswith('{'):
                        del node.attrib[key]
                        key = 'href'
                    node.set(key, self.resource(value, path))
                elif attr == 'style':
                    tokens = tinycss2.parse_component_value_list(value)
                    self.css_tokens(tokens, path)
                    node.set(key, tinycss2.serialize(tokens))
            # HTML serialization closes XHTML empty elements before browser parsing.
            if isinstance(node.tag, str) and etree.QName(node).namespace in (
                'http://www.w3.org/1999/xhtml', 'http://www.w3.org/2000/svg',
                'http://www.w3.org/1998/Math/MathML',
            ):
                node.tag = tag
        etree.cleanup_namespaces(root)
        # XML defaults to UTF-8; HTML byte consumers otherwise guess Windows-1252.
        meta = etree.Element('meta', charset='utf-8')
        head.insert(0, meta)
        style = etree.SubElement(head, 'style')
        style.text = GEOMETRY
        serialized = '<!doctype html>' + etree.tostring(root, encoding='unicode', method='html')
        # Resolve HTML named entities in the oracle too, without loading DTDs.
        expected = ' '.join(html_parser.fromstring(serialized).find('body').itertext())
        return serialized, expected


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('corpus', type=pathlib.Path)
    parser.add_argument('output', type=pathlib.Path)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    manifest = []
    for number, book in enumerate(sorted(args.corpus.glob('*.epub')), 1):
        row = {'book': f'b{number:02}', 'filename': book.name, 'sha256': hashlib.sha256(book.read_bytes()).hexdigest(), 'cases': []}
        try:
            with ZipFile(book) as archive:
                package = Package(archive, args.output)
                if 'META-INF/encryption.xml' in archive.namelist():
                    row['skip'] = 'encryption manifest present; no decryption attempted'
                    manifest.append(row)
                    continue
                container = etree.fromstring(package.read('META-INF/container.xml'), PARSER)
                opf_path = next(e.get('full-path') for e in container.iter() if local_name(e) == 'rootfile')
                opf = etree.fromstring(package.read(opf_path), PARSER)
                items = {e.get('id'): e for e in opf.iter() if local_name(e) == 'item'}
                candidates = []
                for ref in (e for e in opf.iter() if local_name(e) == 'itemref'):
                    item = items[ref.get('idref')]
                    if item.get('media-type') != 'application/xhtml+xml':
                        continue
                    path = package.resolve(item.get('href'), opf_path)
                    root = etree.fromstring(package.read(path), PARSER)
                    body = next(e for e in root.iter() if local_name(e) == 'body')
                    candidates.append({'path': path, 'characters': len(' '.join(body.itertext())), 'images': sum(local_name(e) in ('img', 'image') for e in body.iter()), 'tables': sum(local_name(e) == 'table' for e in body.iter())})
                selected = [max(candidates, key=lambda c: c['characters'])]
                illustrated = max(candidates, key=lambda c: (c['images'], c['tables']))
                if illustrated['images'] and illustrated not in selected:
                    selected.append(illustrated)
                asset_dir = args.output / row['book']
                asset_dir.mkdir(exist_ok=True)
                package.output = asset_dir
                for index, candidate in enumerate(selected):
                    name = f"{row['book']}-{index}"
                    html, expected = package.prepare(candidate['path'])
                    (asset_dir / f'{name}.html').write_text(html)
                    (asset_dir / f'{name}.txt').write_text(expected)
                    row['cases'].append({'id': name, **candidate})
                (asset_dir / 'assets.json').write_text(json.dumps(package.assets, indent=2))
                row['blocked_resources'] = len(package.blocked)
        except Exception as error:
            row['error'] = str(error)
        manifest.append(row)
        print(json.dumps(row), flush=True)
    (args.output / 'corpus.json').write_text(json.dumps(manifest, indent=2))


if __name__ == '__main__':
    main()
