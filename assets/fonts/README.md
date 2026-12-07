# Rune's bundled fonts

Rune embeds these faces (`src/fonts.rs`) so the interface and every code surface use the same
fonts on web and macOS native. Both families are licensed under the SIL Open Font License 1.1;
the licence texts sit beside the files.

| Family | Role | Version / source | Files | Licence |
| --- | --- | --- | --- | --- |
| Allo | interface, prose, headings | 1.2.4, <https://github.com/joshpuckett/allo> | `Allo-Regular.otf`, `Allo-Medium.otf`, `Allo-Bold.otf`, `Allo-Oblique.otf` | `Allo-OFL.txt` (Copyright 2026 Josh Puckett; Copyright (c) 2016 The Inter Project Authors) |
| OpenMono | code, tool arguments, terminals | 1.001, <https://github.com/anomalyco/openmono>, `OpenMonoAll.zip` from its latest release | `OpenMono-Regular.ttf`, `OpenMono-Medium.ttf`, `OpenMono-Bold.ttf`, `OpenMono-Italic.ttf` | `OpenMono-OFL.txt` (Copyright 2015-2026 Renzhi Li; Copyright 2025 Ahmed Hatem; Copyright 2026 Anomaly) |

The four faces carry the weights the UI uses: Regular 400, Medium 500, Bold 700 and Italic 400.
Rune's text stack maps each to its real file, so bold and italic are never synthesized.

Allo ships as its static OpenType faces. OpenMono ships as 1.1 MB TTFs per weight; the copies here
are subset with `pyftsubset` to the ranges below (a Modified Version under the OFL, which declares
no Reserved Font Names), keeping every layout feature, name and hinting table. The full faces cover
Latin, Greek, Cyrillic and Armenian.

```sh
pyftsubset OpenMono-Regular.ttf \
  --unicodes-file=ranges.txt --layout-features='*' --name-IDs='*' \
  --name-languages='*' --notdef-outline --output-file=OpenMono-Regular.ttf
```

`ranges.txt`:

```
U+0020-007E,U+00A0-017F,U+0192,U+0218-021B,U+02C6-02DD,U+0370-03FF,U+0400-045F,U+0490-0491,U+2000-206F,U+20AC,U+2122,U+2190-2193,U+21A9,U+21E7,U+2212,U+2303,U+2318,U+2325,U+232B,U+238B,U+23CE,U+FFFD,U+2190-21FF,U+2200-22FF,U+2300-23FF,U+2500-257F,U+2580-259F,U+25A0-25FF,U+2600-27BF,U+2800-28FF,U+2B00-2BFF,U+E0A0-E0B3
```

The set covers Basic Latin through Latin Extended-B, Greek, Cyrillic, punctuation, arrows, math,
box drawing, block elements, geometric shapes, symbols, braille (the Manager's wave) and the
Powerline range used by terminals. Text outside it falls back to the system's fonts on macOS and
to Rune's bundled fallbacks on the web.
