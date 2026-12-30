# Waveroost identity

The mark uses a stepped waveform with a tall center peak. The first draft used
a 9-unit stroke and a wider waveform. At 16 px the stroke faded into the gaps
between pixels. The final version uses a 13-unit stroke and shorter ends. It
keeps the two troughs distinct at 16 px and remains balanced at 512 px.

| Asset | Use | Minimum width |
| --- | --- | ---: |
| [Color mark](logo-mark.svg) | App icon, favicon, and sidebar | 16 px |
| [Monochrome mark](logo-mark-mono.svg) | Single-color use, with ink from `currentColor` | 16 px |
| [Light-background lockup](logo.svg) | Wordmark on a light background | 128 px |
| [Dark-background lockup](logo-dark.svg) | Wordmark on a dark background | 128 px |

Keep at least one waveform-stroke width (13 units in the source art) of clear
space outside the artwork. Use the square mark alone when the full wordmark
would be smaller than its minimum width. The PNG previews are available at
[16 px](previews/16x16.png), [32 px](previews/32x32.png),
[64 px](previews/64x64.png), and [512 px](previews/512x512.png).

| Role | Color | UI token |
| --- | --- | --- |
| Primary badge | `#273D6E` | `--op-accent-12` |
| Primary waveform and dark-background wordmark | `#E8F0FA` | `--op-accent-2` |
| Inverse badge | `#9CBFE6` | `--op-accent-5` |
| Inverse waveform and light-background wordmark | `#191B21` | `--op-gray-12` |

Inter by Rasmus Andersson and contributors supplies the wordmark outlines.
The source font is the [Inter variable font in Google Fonts](https://github.com/google/fonts/tree/main/ofl/inter),
Git blob `047c92f6e2212473dc436020afed689527076d44`, under the
[SIL Open Font License 1.1](https://github.com/google/fonts/blob/main/ofl/inter/OFL.txt).
The outlined SVGs use weight 680 and optical size 22. FontTools 4.62.1 converted
the glyphs in a temporary virtual environment. The SVGs contain paths and need
no installed font.

Generate desktop icons with `npx tauri icon brand/logo-mark.svg --output <scratch>`
and copy the tracked top-level ICO, ICNS, and PNG files into `src-tauri/icons/`.
Use `--png 16 --png 32 --png 64 --png 512` for the preview set.
