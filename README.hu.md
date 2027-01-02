# Hortobágy Commander

[English](README.md)

Kétpaneles fájlkezelő Rustban, amely a Norton Commander kinézetét és billentyűit követi.
Windowsra, macOS-re és Linuxra készül, két változatban:

- `hc`: terminálban fut, teljes képernyős karakteres felülettel;
- `hc-gui`: saját ablakban fut, bitképes betűkkel és a VGA színeivel.

![Másolás, gyorsnézet képpel, Turbo Pascal- és COBOL-forrással és PDF-fel, majd egy titkosított tároló megnyitása](docs/images/demo.gif)

A két program ugyanazt a képernyőt mutatja és ugyanúgy viselkedik, mert minden a közös magban van.

## Telepítés

Windowson wingettel:

    winget install babo105.HortobagyCommander

Macen [Homebrew-val](https://brew.sh):

    brew install babo105/tap/hortobagy-commander

Utána a `hc` a terminálban, a `hc-gui` saját ablakban indítja el. Az új verziót a `winget upgrade` és a `brew upgrade` hozza.

Letölteni is lehet: a rendszeredhez való csomag a [kiadások](https://github.com/babo105/hortobagy-commander/releases) között van. A Windowsos
programokat az iLocking Kft. írja alá. A `plugins` könyvtár maradjon a programok mellett. A Linuxos csomag az 1.0f
kiadástól létezik, 64 bites Intel és AMD gépre való, glibc 2.35 vagy újabb kell hozzá (Ubuntu 22.04, Debian 12), és az
ALSA könyvtára (`libasound2`), az `hc-gui` programnak X11 alatt a `libxkbcommon-x11-0` is.

## Fordítás

    cargo build --release
    cargo test

Linuxon az ALSA fejlécei is kellenek (`libasound2-dev`).

Windowson az eredmény `target\release\hc.exe` és `hc-gui.exe`.
Macen a `scripts/build-mac.sh` univerzális (Intel és Apple Silicon) programokat és `Hortobagy Commander.app` csomagot készít.

## Felépítés

| Könyvtár | Feladat |
|---|---|
| `crates/core` | Panelek, fájlműveletek, nézőke, szerkesztő, menük. Minden billentyűt kezel, és egy karaktercellás képernyőt rajzol. |
| `crates/vault` | A titkosított tároló, kezelőfelület nélkül. |
| `crates/tui` | A képernyő kirajzolása terminálra (crossterm). |
| `crates/gui` | A képernyő kirajzolása ablakba (winit, softbuffer). |
| `plugins` | A bővítmények és a hozzájuk való Rust könyvtár; a `scripts/build-plugins.sh` fordítja őket. |

A parancsok pszeudoterminálban futnak (Windowson ConPTY), a kimenetük a panelek mögötti képernyőn marad: Ctrl-O.

## Használat

F1 mutatja az összes billentyűt. Amit érdemes tudni:

- Ahol nincsenek funkcióbillentyűk: `Esc 1` ... `Esc 0` = F1 ... F10, `Esc betű` = Alt-betű.
- Macen az ablakos változatban a bal Option az Alt; a jobb Option a kiosztás karaktereit írja.
- Beállítások, felhasználói menü (`hc.mnu`) és kiterjesztések (`hc.ext`): Windowson `%APPDATA%\Hortobagy Commander`,
  Macen `~/Library/Application Support/Hortobagy Commander`, Linuxon `~/.config/hortobagy-commander`.
  Az `hc.mnu` és az `hc.ext` az F9 Commands menüből szerkeszthető.
  A régi `nc.mnu` és `nc.ext` nevű fájlt is elolvassa.
- Az `hc.ini` `editor=` és `viewer=` sorában külső program adható meg, például `editor=code`.
- Archívumok: Enterre a panel az archívum belsejét mutatja (zip, 7z, tar, tar.gz, gz), F5 kimásol belőle, F3 megnéz.
  Más nevű archívumba (például docx) Ctrl-PgDn lép be. Belül F4 szerkeszt, F5 és F6 a másik panelből be is másol, F6 átnevez, F7 könyvtárat készít, F8 töröl.
  Módosításkor új archívum készül, és csak a végén lép a régi helyére; a változatlan fájlokat nem tömöríti újra
  (7z-ben a törölttel egy blokkban lévőket igen).
  Az `hc.ext` szabályai elsőbbséget kapnak: ott a zip külső programhoz is köthető.
- Tömörítés: Alt-F5 (zip, 7z, tar.gz, tar; a típust a név végződése adja). Kibontás: Alt-F6 (ezek és az önálló gz).
  A tömörítés minden processzormagot használ.
  A zip és a 7z jelszóval is védhető (AES-256). A jelszót akkor kéri, amikor kell, és elfelejti, ha már egyik panel sem
  mutatja az archívumot. Rar fájlt és archívumon belüli archívumot nem kezel.
- SFTP: Ctrl-F9 vagy a meghajtók menüje (Alt-F1, Alt-F2). A cím `felhasználó@gép:port/útvonal`, vagy egy név a
  `~/.ssh/config` fájlból. Az ott megadott kulcsokat, az ssh-agentet (Windowson a Pageantot is) használja, végül jelszót kér.
  Az ismeretlen szerver ujjlenyomatát megmutatja, az elfogadottat a `~/.ssh/known_hosts` fájlba írja; ha egy szerver
  kulcsa megváltozott, nem csatlakozik. A jelszó csak a memóriában marad. `ProxyJump` és `ProxyCommand` nincs.
  A szerveren lévő archívumot előbb át kell másolni.
- Titkosított tároló (`.hcv`): Ctrl-T (Files menü, Encrypted container) készít vagy nyit egyet, Enter is megnyitja, és a panelben
  könyvtárként működik. Kívülről a nevek, méretek, idők és a fájlok száma sem látszik. AES-256-GCM titkosít, a jelszót
  Argon2id (1 GiB) védi, kérésre kulcsfájllal együtt; a kiírt helyreállító kulcsot érdemes leírni, mert nélküle és a
  jelszó nélkül a tartalom elveszett. Más is beengedhető a nyilvános kulcsával (X-Wing: ML-KEM-768 és X25519), így egy
  későbbi kvantumszámítógép ellen is véd. A törlés a fájl kulcsát semmisíti meg, utána a jelszóval sem hozható vissza;
  a tároló korábbi másolataiban viszont benne marad. A nézegető és a szerkesztő semmit nem ír belőle a lemezre. A tároló
  bezárul, ha egyik panel sem mutatja, vagy 15 percig nem nyúltak a programhoz. A formátum verziózott és
  [le van írva](docs/vault.md) (angolul); független szakértő még nem vizsgálta.
  A meghajtók menüjéből (Alt-F1, Alt-F2) is megnyitható, bármelyik panelre.
- Háttérműveletek: a másolás ablakában B a háttérbe teszi a munkát, P szünetelteti; a másolás kérdésénél a Queue gomb a
  sor végére állítja. Ctrl-F10 mutatja a listát, a jobb felső sarok pedig azt, hogy hol tartanak. Ha egy háttérben futó
  munka kérdez, megvárja, amíg a listából Enterrel előveszed.
- Keresés: Alt-F7. Több maszk is megadható (`*.rs;*.toml`), a szöveget minden processzormagon keresi, kérésre
  archívumokban is, reguláris kifejezéssel is. F3 a találatnál nyitja meg a fájlt, F5 a találatokat panelbe teszi: ott
  együtt másolhatók, átnevezhetők, törölhetők. Ctrl-PgUp a fájl könyvtárába visz, `..` elhagyja a listát.
- Csoportos átnevezés: Shift-F2. Minta: `[N]` név, `[N2-5]` a név betűi, `[E]` kiterjesztés, `[C3]` háromjegyű számláló,
  `[P]` könyvtár, `[Y][M][D][h][m][s]` a fájl ideje. Az új nevek előre látszanak, F8 visszavonja az utolsó átnevezést.
- Gyorsnézet: Ctrl-Q. Szöveget, képet, zenét, archívumot és könyvtárat is mutat, archívumon belül és szerveren is.
- Színezett forráskód a gyorsnézetben és az F3 nézőben, a régi Borland szerkesztők színeivel: 40 nyelv a Turbo Pascaltól és
  a Turbo C-től a COBOL-on, PL/I-on, JCL-en, RPG-n és TAL-on át a Rustig, a Reactig és a Dartig. F5 kapcsolja ki és be.
  [Új nyelvet](docs/languages.md) egy kis szövegfájl ad hozzá.
- Képek (svg, ico, png, jpg, gif, bmp, webp): F3. PgDn és PgUp lapoz, + és - nagyít, F2 valódi méret, F5 forgat, F6 az
  ikon másik mérete. A terminálos változat is
  éles képet ad, ha a terminál ismeri a Sixelt (Windows Terminal 1.22, iTerm2, WezTerm, foot, xterm) vagy a Kitty
  protokollt, és a régi Windows-konzolablakban is; máshol karakterekből rakja ki. Ha egy terminál rosszul mutatja, a
  `HC_PICTURES` környezeti változó `blocks`, `sixel` vagy `kitty` értéke dönt.
- Zene (mp3, flac, ogg, wav, m4a, aac, aiff): F3. Szóköz szünet, F6 becsukja az ablakot, és a zene tovább szól. A gyorsnézetben
  szóköz indítja és állítja le.
- Hexa szerkesztő: Shift-F3, bármekkora fájlhoz; a fájl hossza nem változik. Fájlok összehasonlítása soronként vagy
  bájtonként: Shift-F7, két kijelölt fájlra vagy a két panel azonos nevű fájljaira.
- Színek: Options menü, Colors. 11 kész téma és 16 saját szín.
- Szinkronizálás: Ctrl-F8 összeveti a két panel könyvtárát (idő vagy tartalom szerint, szerverrel is), és minden fájlnál
  megmutatja az irányt. A nyilakkal lehet változtatni, a szóköz kihagy, Enter indít.
- Files menü: attribútumok és idő. Commands menü: darabolás, egyesítés, ellenőrzőösszegek készítése és ellenőrzése
  (SHA-256, SHA-512, SHA-1, MD5, CRC32, BLAKE3).
- [Bővítmények](docs/plugins.md) (WebAssembly): újabb archívumokat nyitnak meg és újabb fájlokat mutatnak. Elzárva futnak,
  csak annak az egy fájlnak a bájtjait látják, amelyikre meghívták őket. A program melletti `plugins` könyvtárból töltődnek
  be, utána a felhasználói beállítások melletti `plugins` könyvtárból; a Commands, Plugins mindkettőt mutatja.
- Dokumentumok: F3 és a gyorsnézet oldalanként mutatja a PDF, xlsx, xls és docx fájlokat. PgDn/PgUp lapoz, F7 és F8 az előző
  és a következő oldal vagy munkalap, F6 adott oldalra ugrik, F2 egész oldal vagy teljes szélesség. F4 csak a szöveget mutatja,
  abban F7 keres. A régi doc és az rtf szövegként látszik. A docx tördelése egyszerűsített, a diagramok hiányoznak.
- Az infó panel (Ctrl-L) alsó fele a könyvtár `dirinfo` fájlját mutatja. Tab, majd F4, vagy kattintás a gombra: megírja vagy
  módosítja.
- Az Alt, a Ctrl és a Shift nyomva tartására az alsó sor az F1-F10 akkori jelentését mutatja
  (Linuxon csak az ablakos változatban).
- F8 a Lomtárba töröl, Shift-F8 véglegesen. Az Options menüben felcserélhető.
  Szerveren és archívumban a törlés mindig végleges.

## Ami az eredetiből még hiányzik

Az egész lemez előre beolvasott könyvtárfája.

## Betűkészlet

A `crates/gui/assets` bitképei a Terminus Font 4.x félkövér változatából készültek (SIL OFL 1.1, lásd `FONT-LICENSE.txt`).

## Kiadás

A verziószám két helyen van: a `Cargo.toml` fájlban (1.0.5) és a `crates/core/src/lib.rs` `VERSION` sorában (1.0f).
Kiadni az Actions oldalon a Release munkafolyamat Run workflow gombjával lehet, vagy a `v1.0f` címke feltöltésével.
A GitHub ekkor lefordítja a Windows, a Mac és a Linux változatot, az első kettőt aláírja, ha az
[aláírás](docs/signing.md) be van állítva,
és kiadást készít belőlük. Beállított aláírásnál csak a `main` ágon indított gomb működik, a címke nem.
A tesztek a pull requestben futnak; a kiadás csak akkor ismétli meg őket, ha pontosan ezt a kódot ott még nem tesztelték.

Kiadás után a [Homebrew-tároló](https://github.com/babo105/homebrew-tap) egy napon belül magától frissül. A wingethez pull
request kell a [winget-pkgs](https://github.com/microsoft/winget-pkgs) repóba az új verzióval, címmel és SHA-256 összeggel.

## Közreműködés

Hibát és ötletet [itt](https://github.com/babo105/hortobagy-commander/issues) lehet beküldeni, magyarul is. A módosításokról
a [CONTRIBUTING.md](CONTRIBUTING.md) szól. Biztonsági hibát [nem nyilvánosan](SECURITY.md) érdemes jelezni.

## Licenc

GPL 3-as vagy bármely későbbi változata, lásd [LICENSE](LICENSE). A program szabadon használható és módosítható,
de aki továbbadja, annak a forrást is ugyanezzel a licenccel kell adnia.

Az ihlető a Norton Commander. A programnak nincs köze a Norton védjegy tulajdonosához.
