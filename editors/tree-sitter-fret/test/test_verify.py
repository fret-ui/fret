import tempfile
import unittest
from pathlib import Path

from verify import read_exemplars


REPO_ROOT = Path(__file__).resolve().parents[3]


class ReadExemplarsTests(unittest.TestCase):
    def test_language_spec_has_all_three_named_exemplars(self):
        blocks = read_exemplars(REPO_ROOT / "docs" / "fret-language-spec.md")
        self.assertGreaterEqual(len(blocks), 3)
        for block in blocks:
            self.assertIn("@fret(1)", block)

    def test_missing_any_exemplar_raises(self):
        partial_spec = """# Spec
## 6. Exemplars
### Exemplar A: First
```fret
@fret(1)
export component A() { frame }
```
### Exemplar C: Third
```fret
@fret(1)
export component C() { frame }
```
"""
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "spec.md"
            path.write_text(partial_spec, encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "missing Fret exemplar.*B"):
                read_exemplars(path)

    def test_empty_exemplar_block_raises(self):
        missing_fence = """# Spec
## 6. Exemplars
### Exemplar A: First
```fret
@fret(1)
export component A() { frame }
```
### Exemplar B: Second
No code block here.
### Exemplar C: Third
```fret
@fret(1)
export component C() { frame }
```
"""
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "spec.md"
            path.write_text(missing_fence, encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "missing Fret exemplar.*B"):
                read_exemplars(path)


if __name__ == "__main__":
    unittest.main()
