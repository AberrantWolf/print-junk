"""Guard the oracle/resource boundary independently of renderer output."""
import pathlib
import tempfile
import unittest
from zipfile import ZipFile
from prepare_corpus import Package


class PreparationTests(unittest.TestCase):
    def test_utf8_and_html_entities_survive_xml_to_html(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            with ZipFile(root / 'book.epub', 'w') as archive:
                archive.writestr('chapter.xhtml', '''<?xml version="1.0" encoding="utf-8"?>
                  <!DOCTYPE html [<!ENTITY mdash "&#8212;">]>
                  <html xmlns="http://www.w3.org/1999/xhtml"><head><title>Test</title></head>
                  <body><p>café &mdash; 日本語</p></body></html>''')
            with ZipFile(root / 'book.epub') as archive:
                html, text = Package(archive, root).prepare('chapter.xhtml')
                self.assertIn('charset="utf-8"', html)
                self.assertEqual(text, 'café — 日本語')

    def test_resource_paths_are_confined_and_remote_fetches_are_not_performed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            with ZipFile(root / 'book.epub', 'w') as archive:
                package = Package(archive, root)
                self.assertIsNone(package.resolve('https://example.invalid/image.png', 'a/b.xhtml'))
                with self.assertRaises(ValueError):
                    package.resolve('../../secret', 'a/b.xhtml')
                self.assertEqual(package.resolve('../images/picture.png', 'a/b.xhtml'), 'images/picture.png')

    def test_cyclic_css_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            with ZipFile(root / 'book.epub', 'w') as archive:
                archive.writestr('a.css', '@import "b.css";')
                archive.writestr('b.css', '@import "a.css";')
            with ZipFile(root / 'book.epub') as archive:
                package = Package(archive, root)
                with self.assertRaises(ValueError):
                    package.css('@import "b.css";', 'a.css')


if __name__ == '__main__':
    unittest.main()
