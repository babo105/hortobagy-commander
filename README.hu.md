# Hortobágy Commander

[English](README.md)

Kétpaneles fájlkezelő Rustban, amely a Norton Commander kinézetét és billentyűit követi.
Windowsra és macOS-re készül, két változatban:

- `hc`: terminálban fut, teljes képernyős karakteres felülettel;
- `hc-gui`: saját ablakban fut, bitképes betűkkel és a VGA színeivel.

A két program ugyanazt a képernyőt mutatja és ugyanúgy viselkedik, mert minden a közös magban van.

## Fordítás

    cargo build --release
    cargo test

Windowson az eredmény `target\release\hc.exe` és `hc-gui.exe`.
Macen a `scripts/build-mac.sh` univerzális (Intel és Apple Silicon) programokat és `Hortobagy Commander.app` csomagot készít.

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
- Beállítások, felhasználói menü (`nc.mnu`) és kiterjesztések (`nc.ext`): Windowson `%APPDATA%\Hortobagy Commander`,
  Macen `~/Library/Application Support/Hortobagy Commander`. Az `nc.mnu` és az `nc.ext` az F9 Commands menüből szerkeszthető.
- Az `hc.ini` `editor=` és `viewer=` sorában külső program adható meg, például `editor=code`.
- Archívumok: Enterre a panel az archívum belsejét mutatja (zip, 7z, tar, tar.gz, gz), F5 kimásol belőle, F3 megnéz.
  Más nevű archívumba (például docx) Ctrl-PgDn lép be. Belül F4 szerkeszt, F5 és F6 a másik panelből be is másol, F6 átnevez, F7 könyvtárat készít, F8 töröl.
  Módosításkor új archívum készül, és csak a végén lép a régi helyére; a változatlan fájlokat nem tömöríti újra
  (7z-ben a törölttel egy blokkban lévőket igen).
  Az `nc.ext` szabályai elsőbbséget kapnak: ott a zip külső programhoz is köthető.
- Tömörítés: Alt-F5 (zip, 7z, tar.gz, tar; a típust a név végződése adja). Kibontás: Alt-F6 (ezek és az önálló gz).
  A tömörítés minden processzormagot használ.
  Jelszóval védett archívumot és rar fájlt nem kezel.
- Az Alt, a Ctrl és a Shift nyomva tartására az alsó sor az F1-F10 akkori jelentését mutatja
  (Linuxon csak az ablakos változatban).
- A törlés végleges, nem a Lomtárba kerül, mint az eredetiben.

## Ami az eredetiből még hiányzik

Könyvtárak szinkronizálása, fájlattribútumok, darabolás és egyesítés,
az egész lemez előre beolvasott könyvtárfája.

## Betűkészlet

A `crates/gui/assets` bitképei a Terminus Font 4.x félkövér változatából készültek (SIL OFL 1.1, lásd `FONT-LICENSE.txt`).

## Kiadás

A verziószám két helyen van: a `Cargo.toml` fájlban (1.0.0) és a `crates/core/src/lib.rs` `VERSION` sorában (1.0a).
Kiadni az Actions oldalon a Release munkafolyamat Run workflow gombjával lehet, vagy a `v1.0a` címke feltöltésével.
A GitHub ekkor lefordítja a Windows és a Mac változatot, aláírja őket, ha az [aláírás](docs/signing.md) be van állítva,
és kiadást készít belőlük. Beállított aláírásnál csak a `main` ágon indított gomb működik, a címke nem.

## Licenc

GPL 3-as vagy bármely későbbi változata, lásd [LICENSE](LICENSE). A program szabadon használható és módosítható,
de aki továbbadja, annak a forrást is ugyanezzel a licenccel kell adnia.

Az ihlető a Norton Commander. A programnak nincs köze a Norton védjegy tulajdonosához.
