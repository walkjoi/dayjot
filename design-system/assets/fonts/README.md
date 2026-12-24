# Bundled fonts

Every file here ships inside the app bundle; nothing is fetched at runtime.
All families are licensed under the [SIL Open Font License 1.1](https://openfontlicense.org),
which permits bundling and redistribution inside this MIT-licensed app. The
fonts themselves remain under the OFL, not MIT.

| Family | Files | Version | Source | Role |
| --- | --- | --- | --- | --- |
| Inter | `InterVariable*.woff2` | 4.0 | [rsms/inter](https://github.com/rsms/inter) | The interface font (`--font-sans`) |
| LXGW WenKai Screen 霞鹜文楷 | `LXGWWenKaiScreen.woff2` | 1.522 | [lxgw/LxgwWenkai-Screen](https://github.com/lxgw/LxgwWenkai-Screen) | The note font (`--font-reading`): screen-tuned kaiti, one face for Latin + CJK |

The woff2 files are straight `fonttools ttLib.woff2 compress` conversions of
the upstream TTFs — no subsetting, so CJK coverage stays complete (names and
rare characters in a journal must not fall out of the font).
