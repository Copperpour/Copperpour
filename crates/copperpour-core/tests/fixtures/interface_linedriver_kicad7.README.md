# KiCad 7 symbol with bold texts

`interface_linedriver_kicad7.kicad_sym` holds `DS89C21` from KiCad's stock
`Interface_LineDriver` library, kicad-symbols tag `7.0.10`: the library's header line
and the symbol's block, copied unchanged, then the closing `)`.

```text
curl -O https://gitlab.com/kicad/libraries/kicad-symbols/-/raw/7.0.10/Interface_LineDriver.kicad_sym
sha256 816341e4f5a31863f5f4b261dc2ad7558c314597ffdc85ff02015af2e017f4e7  (the stock library)
sha256 3bece3a91794b951be2e3bcaab270578849604bfd98f9119eafd4b1e7a6dfc97  (this file)
```

It is in the KiCad 6/7 format (`version 20220914`), which writes a bold text's flag
as a bare atom, `(effects (font (size 1.27 1.27) bold))` in `DS89C21_0_0`, where
KiCad 8 and later write `(bold yes)`. KiCad 10.0.8 reads both texts as bold:
`kicad-cli sym upgrade --force` of this file writes them with `(bold yes)`.
