# NC2

Kétpaneles fájlkezelő Rustban, amely a Norton Commander kinézetét és billentyűit követi.
Windowsra és macOS-re készül, két változatban:

- `nc2`: terminálban fut, teljes képernyős karakteres felülettel;
- `nc2-gui`: saját ablakban fut, bitképes betűkkel és a VGA színeivel.

A két program ugyanazt a képernyőt mutatja és ugyanúgy viselkedik, mert minden a közös magban van.

## Fordítás

    cargo build --release
    cargo test

Windowson az eredmény `target\release\nc2.exe` és `nc2-gui.exe`.
Macen a `scripts/build-mac.sh` univerzális (Intel és Apple Silicon) programokat és `NC2.app` csomagot készít.

## Felépítés

| Könyvtár | Feladat |
|---|---|
| `crates/core` | Panelek, fájlműveletek, nézőke, szerkesztő, menük. Minden billentyűt kezel, és egy karaktercellás képernyőt rajzol. |
| `crates/tui` | A képernyő kirajzolása terminálra (crossterm). |
| `crates/gui` | A képernyő kirajzolása ablakba (winit, softbuffer). |

A parancsok pszeudoterminálban futnak (Windowson ConPTY), a kimenetük a panelek mögötti képernyőn marad: Ctrl-O.

## Használat

F1 mutatja az összes billentyűt. Amit érdemes tudni:

- Ahol nincsenek funkcióbillentyűk: `Esc 1` ... `Esc 0` = F1 ... F10, `Esc betű` = Alt-betű.
- Macen az ablakos változatban a bal Option az Alt; a jobb Option a kiosztás karaktereit írja.
- Beállítások, felhasználói menü (`nc.mnu`) és kiterjesztések (`nc.ext`): Windowson `%APPDATA%\NC2`,
  Macen `~/Library/Application Support/NC2`. Az `nc.mnu` és az `nc.ext` az F9 Commands menüből szerkeszthető.
- Az `nc2.ini` `editor=` és `viewer=` sorában külső program adható meg, például `editor=code`.
- Archívumok: Enterre a panel az archívum belsejét mutatja (zip, 7z, tar, tar.gz, gz), F5 kimásol belőle, F3 megnéz.
  Más nevű archívumba (például docx) Ctrl-PgDn lép be. Belülről az archívum nem módosítható.
  Az `nc.ext` szabályai elsőbbséget kapnak: ott a zip külső programhoz is köthető.
- Tömörítés: Alt-F5 (zip, 7z, tar.gz, tar; a típust a név végződése adja). Kibontás: Alt-F6 (ezek és az önálló gz).
  Jelszóval védett archívumot és rar fájlt nem kezel.
- Az Alt, a Ctrl és a Shift nyomva tartására az alsó sor az F1-F10 akkori jelentését mutatja
  (Linuxon csak az ablakos változatban).
- A törlés végleges, nem a Lomtárba kerül, mint az eredetiben.

## Ami az eredetiből még hiányzik

Könyvtárak szinkronizálása, fájlattribútumok, darabolás és egyesítés,
az egész lemez előre beolvasott NCD fája.

## Betűkészlet

A `crates/gui/assets` bitképei a Terminus Font 4.x félkövér változatából készültek (SIL OFL 1.1, lásd `FONT-LICENSE.txt`).
