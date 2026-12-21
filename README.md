# VeilPDF

[![CI](https://github.com/veilzon/veilpdf/actions/workflows/ci.yml/badge.svg)](https://github.com/veilzon/veilpdf/actions/workflows/ci.yml)

<img src="data/icons/io.github.veilzon.VeilPdf-256.png" width="140" align="right" alt="VeilPDF logosu">

**Pardus 23 ve Pardus ETAP 23 akıllı tahtalar için Rust + libadwaita + PDFium ile yazılmış hızlı, dokunmatik dostu PDF okuyucu.**

Okular'daki sürekli aşağı kaydırma düzenini ve alışkanlıklarını temel alır; arayüzü libadwaita ile modern ve sade kalır. Metin seçimi, not alma, form doldurma gibi yükler yoktur: yalnızca hızlı ve akıcı PDF görüntüleme.

![VeilPDF okuyucu ekranı](docs/screenshots/viewer.png)

## Özellikler

- **Okular tarzı sürekli kaydırma:** Sayfalar alt alta, gri zemin üzerinde; varsayılan zoom "Genişliğe Sığdır". Sayfaların büyük çoğunluğu tek genişlikteyse bu genişlik esas alınır (tek tük geniş kapak/spread sayfaları yatay kaydırılır); belirgin bir baskın boyut yoksa en geniş sayfaya göre sığdırılır. Sayfalar cihaz pikseli gridine hizalanarak çizilir, böylece kesirli kaydırma/zoom koordinatları metni bulanıklaştırmaz.
- **Okular tarzı yerleşim:** Üstte tek araç çubuğu (Aç, kenar çubuğu, sayfa numarası, zoom −/yüzde/+ , tam ekran, menü), solda **Sayfalar** (küçük resimler) ve **İçindekiler** (PDF yer imleri) sekmeleri, altta ince durum çubuğu.
- **Kitap sayfasıyla git:** Ders kitaplarının PDF'sinde basılı sayfa numarası PDF sayfa numarasından farklıdır (kapak/içindekiler sayfaları yüzünden). VeilPDF açılışta sayfaların üst/alt kenarındaki basılı numaraları PDFium metin katmanından otomatik algılar ve belge genelindeki kaymayı (ör. kitap 14 = PDF 15) hesaplar. Sayfa kutusuna artık kitap sayfası yazılır; durum çubuğunda `Kitap 14 · PDF 15 / 193` birlikte görünür, küçük resim etiketleri de kitap sayfasını gösterir. Numarasız ön sayfalarda kutu boş (`–`) kalır; metin katmanı olmayan taranmış belgelerde PDF numaralandırması kullanılmaya devam eder.
- **Dokunmatik öncelikli:** Tek parmakla sürükleyip **ataletle** kaydırma (dokunmatiği fare gibi bildiren eski ETAP sürücülerinde de çalışır), ETAP 23 X11 dahil iki parmak pinch zoom, büyük dokunma hedefleri, fare tekerleği ve klavye desteği.
- **Yüksek kalite, donmayan zoom:** Sayfalar **döşemeli (tile) vektör render** ile çizilir. 400%–800% zoom'da tüm sayfa dev bir bitmap'e dönüştürülmez; yalnızca ekranda görünen 512×512 px'lik döşemeler PDFium tarafından vektör olarak yeniden çizilir. Metinler her zoom seviyesinde keskindir; büyük gömülü görsellerde bellek sınırlı kalır.
- **Anında his:** Her sayfa için 700 px genişliğinde ön izleme arkada hazırlanır; kaydırma sırasında bu katman anında hareket eder, net döşemeler hareket durunca merkeze yakınlık sırasına göre gelir. Arayüz iş parçacığı hiçbir zaman PDF render beklemez.
- **Hızlı açılış:** Sayfa boyutları PDFium'un `FPDF_GetPageSizeByIndexF` API’siyle sayfa içeriği ayrıştırılmadan okunur; bağlantı açıklamaları yalnızca görünen sayfalar için ilk boyamadan sonra taranır. İlk render işleri belge kurulur kurulmaz gönderilir; kenar çubuğu, kitap sayfası eşlemesi, karşılama ekranı varsayılan okuyucu sorgusu ve otomatik güncelleme denetimi ilk boyamayı beklemeden yarışmaz, sonrasına planlanır. Pardus/ETAP X11’de varsayılan olarak Cairo yazılım render’ı kullanılır (`GSK_RENDERER` ile değiştirilebilir); GL probe gecikmesi ve Mesa bellek şişmesi önlenir.
- **Az RAM:** Ham doku önbellekleri tek bir uyarlanabilir bütçeyle sınırlıdır: normalde 16 + 32 + 8 = 56 MiB (base + döşeme + küçük resim), `MemAvailable` 768 MiB’nin altındaysa 8 + 16 + 4 = 28 MiB. Küçük resimler byte bütçesiyle LRU’lanır, önbellekten çıkan resimlerin kenar çubuğu referansları temizlenir; zoom değişince eski ölçekli döşemeler atılır ve tamamen döşemelerle kaplı alanda temel ön izleme yeniden çizilmez.
- **Sanal kenar çubuğu:** **Sayfalar** ve **İçindekiler** listeleri `GtkListView` + `GtkStringList` ile sanallaştırıldı; yalnızca ekranda görünen satırların widget’ları oluşturulur. 2000 sayfa/4000 başlıkta bile sayfa sayısıyla doğrusal widget yığını oluşmaz; bağlanan satır küçük resmini `ViewerCore` önbelleğinden alır, önbellekten çıkanların referansı bırakılır.
- **Toplu döşeme render’ı:** Aynı sayfanın ardışık döşemeleri tek `FPDF_LoadPage` altında en fazla 4’lük gruplar hâlinde çizilir; içerik akışı her döşeme için yeniden ayrıştırılmaz. Sonuçlar yine döşeme döşeme hemen arayüze iletilir; `--self-test` bu toplu yolu da ölçer.
- **Metin seçimi yok:** Sayfalar özel bir tuvalde piksel olarak çizilir; seçim, kopyalama, imleç veya metin katmanı yoktur. Sürükleme her zaman kaydırır (sabit dokunma/tıklama bağlantı veya QR açar).
- **Tıklanabilir bağlantılar ve QR kodları:** Sayfa içindeki `http`, `https` ve `mailto` bağlantıları ile QR kodları tek dokunuş/tıklamayla varsayılan tarayıcıda açılır (`xdg-open`, yoksa `gio open`). Bağlantı açıklaması taşımayan QR görselleri (ör. kapaktaki QR) dokunulan noktanın çevresinden PDFium ile taranıp `rqrr` ile çözülür; ek sistem bağımlılığı yoktur. Sürükleme yine kaydırır; imleç bağlantı/QR üzerinde el işaretine döner.
- **Tam ekran sunum:** Üst çubuk, kenar çubuğu ve durum çubuğu gizlenir; üstte ortaya çıkan yüzer kontrol çubuğu (‹ sayfa ›, −, yüzde, +, çık) 3 saniye sonra kendiliğinden gizlenir, ekrana dokununca geri gelir. Ekran uykusu GTK inhibit ile engellenir. `F5`/`F11`/`Esc`.
- **Tek tıkla varsayılan PDF okuyucu:** Karşılama ekranındaki "Varsayılan PDF okuyucu yap" düğmesi veya menüdeki aynı adlı eylem; gerekirse kullanıcı dizinine `.desktop` ve ikonları kurar, `xdg-mime` ile `application/pdf` (ve `application/x-pdf`) eşlemesini ayarlar. Yalnızca kullanıcının kendi oturumunu etkiler.
- **Modern ve sade arayüz:** Minimal yeni logo, libadwaita adlandırılmış renkleriyle açık/koyu temaya uyumlu CSS, hap biçimli araç çubuğu kontrolleri ve segmentli kenar çubuğu sekmeleri. Pardus/Cinnamon X11’de pencere yöneticisinin kendi başlık çubuğu ve yerel kapatma düğmesi korunur; VeilPDF’in libadwaita araç çubuğu pencerenin içinde (`AdwApplicationWindow` içeriği) durur. Böylece ayrı pencere çerçevesi görünse bile pencere her zaman kapatılabilir.
- **Karşılama ekranı:** Logo, büyük "PDF Aç" düğmesi, varsayılan okuyucu düğmesi ve son açılan 6 belge. PDF'yi pencereye sürükleyip bırakmak da mümkün. PDF dosya yöneticisinden veya komut satırından açıldığında karşılama ekranı gösterilmez; doğrudan görüntüleyici ve kısa bir yükleme katmanı gelir.
- **Son okuma konumundan devam:** Her PDF için son sayfa, sayfa içi konum ve zoom `~/.config/veilpdf/progress.txt` içinde saklanır; belge yeniden açıldığında kaldığın yerden devam eder.
- **Otomatik güncelleme:** Uygulama her açılışta GitHub'daki en son sürümü denetler; yeni sürüm varsa onayından sonra `.deb` paketini indirip `pkexec`/polkit yetkisiyle `apt-get` üzerinden üzerine kurar. Menüdeki **Güncellemeleri denetle** eylemiyle elle de denetlenebilir. Otomatik kurulum Pardus/Debian `.deb` kurulumlarında çalışır; geliştirme kopyasında kullanılamadığına dair bilgi verir.
- **Güncel ikon:** Uygulama açılışta gömülü ikonları kullanıcı ikon temasına (`~/.local/share/icons/hicolor`) senkronlar; masaüstü ikonu ve **Hakkında** penceresi eski sürümlerden kalan logoyu göstermez.
- **Çevrimdışı ve bağımsız çalışma:** PDFium (`libpdfium.so`) `.deb` paketinin içinde gelir; Pardus 23'te ek kurulum gerekmez. Pardus 23'ün X11/Cinnamon tabanına ve düşük donanımlı (2 GB RAM) ETAP tahtalarına göre tasarlanmıştır.

![VeilPDF karşılama ekranı](docs/screenshots/welcome.png)

## Kurulum (Pardus 23 / ETAP 23)

1. [Releases](https://github.com/veilzon/veilpdf/releases) sayfasından (veya Actions çalışmasının `veilpdf-deb` artifact'ından) `veilpdf_0.1.9_amd64.deb` dosyasını indirin.
2. Kurun:

   ```bash
   sudo apt install ./veilpdf_0.1.9_amd64.deb
   ```

   veya dosya yöneticisinde çift tıklayıp Pardus Paket Kurucu ile açın.

3. Uygulamayı menüden **VeilPDF** olarak veya terminalden `veilpdf` / `veilpdf Ders.pdf` şeklinde başlatın.
4. Varsayılan PDF okuyucu yapmak için karşılama ekranındaki **Varsayılan PDF okuyucu yap** düğmesine basın (veya menüyü kullanın). PDF'lere çift tıklayınca VeilPDF açılır.

> Not: `.deb` paketi GitHub Actions içinde **Debian 12 (Bookworm)** konteynerinde derlenir; Pardus 23 ve ETAP 23 de Debian 12 tabanlıdır. Bu sayede ikili dosya Pardus 23 kütüphaneleriyle (glibc 2.36, GTK 4.8, libadwaita 1.2 uyumlu API) derlenir.

## Kullanım

| Eylem | Dokunmatik / fare | Klavye |
|---|---|---|
| Kaydırma | Tek parmakla sürükle (ataletli), tekerlek, sağdaki kaydırma çubuğu | Yukarı/Aşağı, PageUp/PageDown, Boşluk |
| Sayfa değiştir | Küçük resme / içindekiler satırına dokun, üstteki ‹ › veya sayfa numarası | PageDown/PageUp, Boşluk (Shift+Boşluk geri), Sol/Sağ |
| İlk / son sayfa | Sayfa numarasına yaz | Home / End, Ctrl+Home / Ctrl+End |
| Yakınlaştır | Üstteki − / +, yüzde menüsü, iki parmak pinch | Ctrl++ / Ctrl+-, Ctrl+0 (genişliğe sığdır), Ctrl+1 (%100) |
| Yüzde menüsü | Yüzdeye dokun: Genişliğe Sığdır, Sayfaya Sığdır, %50–%800 | — |
| PDF aç | "Aç" düğmesi, karşılama ekranındaki "PDF Aç", pencereye sürükle-bırak | Ctrl+O |
| Tam ekran | Sağ üstteki tam ekran düğmesi | F5 / F11, çıkmak için Esc |
| Kenar çubuğu | Sol üstteki liste düğmesi | — |
| Bağlantı / QR aç | Sayfadaki bağlantıya veya QR koduna tıkla/dokun (sürükleme kaydırır) | — |

Sayfa numarası kutusuna gidilecek sayfa yazılıp **Enter**'a basılır. Belgede basılı kitap sayfası eşlemesi algılandıysa kutu kitap sayfasını kabul eder ve gösterir (ör. `14` yazınca PDF 15. sayfa açılır); durum çubuğu hem kitap hem PDF numarasını verir. Sayfa kutusu odaktayken yazılanlar kısayol olarak yorumlanmaz.

## Tasarım ve performans notları

- **İş parçacıkları:** Tüm PDFium çağrıları tek bir arka plan işçisinde çalışır. Ana iş parçacığı yalnızca arayüz, sanal tuval kompozisyonu, önbellekler ve jestleri işler. Sonuçlar ham BGRA tamponlar olarak döner ve `GdkMemoryTexture`'ya sarılır. Belge nesli (`generation`) sayacı, eski belgeye ait geç sonuçların yeni belgeye karışmasını engeller.
- **İki katmanlı gösterim:** Her sayfa için 700 px genişliğinde temel ön izleme (`Base`) + görünür alan için 512×512 px döşemeler (`Tile`). Döşemeler `FPDF_RenderPageBitmapWithMatrix` ile yalnızca ilgili bölge için çizilir; tam sayfa yüksek çözünürlüklü bitmap hiç ayrılmaz. Böylece 800% zoom'da bile bellek zoom'la patlamaz. İşçi, aynı sayfanın ardışık en fazla 4 döşemesini tek `FPDF_LoadPage` altında toplu çizer (`Renderer::render_tile_batch`); her döşeme çizilir çizilmez callback ile `Event::Rendered` olarak gönderilir, böylece ilk keskin döşeme gecikmez.
- **Önbellek bütçeleri:** Ham doku bütçesi `src/memory.rs` içinde seçilir: normalde temel ön izleme 16 MiB, döşeme 32 MiB, küçük resim 8 MiB; `MemAvailable` 768 MiB altındaysa sırasıyla 8/16/4 MiB. Ekranda görünenler pinlenir; pinli öğeler bütçeyi aşamaz. Küçük resimler byte bütçesiyle LRU’lanır ve önbellekten çıkanların `GtkPicture` referansları temizlenir. PDFium’un görsel önbelleği `FPDF_RENDER_LIMITEDIMAGECACHE` ile sınırlanır.
- **Açılış sırası ve tembel işler:** `Renderer::open` yalnızca belgeyi açar, sayfa boyutlarını sayfa ağacından okur, başlık ve içindekileri çıkarır; tüm sayfaları `FPDF_LoadPage` ile yüklemez. Bağlantı açıklamaları `ScanLinks` ile görünen sayfalar için ilk boyamadan sonra taranır (taranmamış sayfaya dokunulursa işçi linki/QR’ı anında çözer). Kitap sayfası eşlemesi (`ScanBookMap`) ilk sayfa çizildikten sonra işçide **sayfa sayfa** ilerler: her render işi arasında bir örnek sayfa taranır, kuyruk boşken de adım adım devam eder; 5 sayfa aynı sıfırdan farklı farkı destekleyince erken biter. Böylece uzun bir tarama tek seferde scroll’u bloklamaz ve `BookMapReady` hazır olunca sayfa kutusu ile küçük resim etiketleri güncellenir. Kenar çubuğu ilk temel önizleme geldikten sonra idle’da sanal listelerle doldurulur.
- **Sanal kenar çubuğu:** `SidebarUi` içinde sayfa küçük resimleri ve içindekiler `GtkListView` + `SignalListItemFactory` ile çizilir; model yalnızca satır sayısını taşır (`GtkStringList`), gerçek başlık/etiket verisi `Rc<RefCell<...>>` içinde durur. `connect_bind` satır bağlanırken etiketi, kitap sayfası haritasını ve `ViewerCore::cached_thumbnail` üzerinden önbellekteki dokuyu uygular; `connect_unbind` resmi bırakır. Böylece 2000 sayfada yalnızca görünen ~8–12 satır widget’ı yaşar.
- **İş önceliği:** Görünür sayfaların temel ön izlemeleri → komşu sayfa temel ön izlemeleri → ekran merkezine yakın döşemeler → küçük resimler. Jest sürerken (sürükleme, pinch, tekerlek yumuşatma) yeni döşeme istenmez; yalnızca temel ön izlemeler istenir. Yeni görünüm geldiğinde bekleyen iş kuyruğu anında değiştirilir.
- **Dokunmatik:** Özel tuval `GestureDrag` + atalet, `GestureZoom` (pinch), `GestureClick` ve `EventControllerScroll` kullanır. `GestureClick`, `GestureDrag` ile gruplanır; yalnızca sabit dokunma/tıklama bağlantı/QR açar, sürükleme kaydırır. ETAP 23'teki GTK 4.8 X11 dokunmatik hatası için `EventControllerLegacy` ham `GDK_TOUCH_*` olaylarından iki parmak pinch yedeği üretir; touchpad ve düzeltilmiş GTK sürümlerinde `GestureZoom` kullanılmaya devam eder. Pinch'te parmakların orta noktası çapa alınır; zoom sırasında içerik parmakların altında sabit kalır. İki parmak hareketi tek parmak sürüklemeyi iptal eder.
- **Okuma konumu kalıcılığı:** Konum 600 ms debounce ile ve pencere kapanırken diske yazılır; dosya değiştirmeden atomik olarak güncellenir. Kayıt yoksa belge eski davranışla sayfa 1 / Genişliğe Sığdır açılır.
- **Bağlantı ve QR işleme:** URI link açıklamaları açılışta toplu taranmaz; `ScanLinks` ile yalnızca görünen sayfalar (en fazla 4) ilk boyamadan sonra taranır ve sayfa başına `ActiveDoc.links` içinde tutulur (dahili sayfa atlama linkleri kapsam dışı). Henüz taranmamış bir sayfaya dokunulursa işçi `DecodeQr` sırasında önce o sayfanın linklerini tarar; dokunulan nokta bir linke denk geliyorsa QR kırpma taraması yapılmadan `link_hit` döner. Aksi hâlde dokunulan noktanın çevresinde ±160 pt'lik bölge 2,5 px/pt ile render edilip `rqrr` ile QR aranır; yalnızca dokunulan nokta çözülen QR dörtgeninin içindeyse açar. Çözülen QR'lar sayfa başına bellekte önbelleklenir; yalnızca `http`, `https`, `mailto` şemaları kabul edilir.
- **Kitap sayfası algılama:** Belgeden eşit aralıklı en fazla 16 sayfa (daha azsa tümü) örneklenir; yalnızca üst/alt %15'lik kenar bandındaki glif kutuları PDFium'dan okunur. Aday, satırda yalnızca 1–4 haneli sıfırdan farklı bir sayı ve isteğe bağlı tirelerden oluşan izole bir parça olmalıdır; alt kenar üst kenara yeğdir. Sayfa başına `basılı − PDF` farkları oylanır; 5 sayfa aynı sıfırdan farklı farkı destekleyince tarama erken biter; aksi hâlde en az 3 sayfa ve etiketli sayfaların 3/5 çoğunluğu aranır. Saf mantık ayrı `src/book_pages.rs` modülündedir; PDFium işçisi yalnızca kenar gliflerini toplar ve taramayı render işleri arasında birer sayfa ilerletir.
- **GTK 4.8 / libadwaita 1.2 uyumu:** `gtk4` yalnızca `v4_8`, `libadwaita` yalnızca `v1_2` + `gtk_v4_6` özellikleriyle derlenir; daha yeni API'ler kullanılmaz. Bu nedenle ikili Pardus 23'teki GTK 4.8.3 / libadwaita 1.2.2 ile çalışır.

## Geliştirme

Gereksinimler (Debian 12 / Pardus 23):

```bash
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev \
  libglib2.0-dev desktop-file-utils appstream xdg-utils shared-mime-info \
  xvfb fonts-dejavu-core python3 curl
# Rust >= 1.92 (rustup önerilir)
```

```bash
./scripts/fetch-pdfium.sh          # sabitlenmiş PDFium'u vendor/pdfium/ içine indirir (SHA-256 doğrulamalı)
cargo test --release --locked      # birim + PDFium entegrasyon testleri
cargo build --release --locked
./target/release/veilpdf --self-test tests/fixtures/sample.pdf tests/fixtures/heavy.pdf tests/fixtures/book_pages.pdf
xvfb-run -a -s "-screen 0 1366x900x24" env GDK_BACKEND=x11 GSK_RENDERER=cairo GTK_A11Y=none \
  ./target/release/veilpdf --gui-smoke tests/fixtures/sample.pdf
./scripts/build-deb.sh             # target/deb/veilpdf_0.1.9_amd64.deb (dpkg-dev gerekir)
VEILPDF_PERF=1 ./target/release/veilpdf --self-test tests/fixtures/heavy.pdf   # aşama zaman damgaları (stderr)
```

- `--self-test`: başsız render motoru testi; açılış süresini, sayfa/döşeme sürelerini, en büyük döşeme boyutunu ve algılanan kitap sayfası eşlemesini raporlar. `heavy.pdf` 3200×2200 gömülü görsel ve yoğun metin içerir; `book_pages.pdf` 3 numarasız ön sayfa + basılı 1–4 sayfalarıyla kayma algılamayı sınar.
- `VEILPDF_PERF=1`: süreç başlangıcı, startup, pencere, PDFium açılış aşamaları, ilk temel önizleme, kenar çubuğu ve kitap sayfası taraması için monotonik zaman damgalarını `[perf] ... ms` biçiminde stderr’e yazar; kapalıyken sıfır ek yük getirir.
- `--gui-smoke`: pencereyi açar, belgeyi yükler ve ~2,2 saniye sonra çıkar.
- `scripts/ci-screenshot.sh`: Xvfb + Openbox altında pencerenin açıldığını, kullanıcı ikon senkronunu (`cmp`), pencere yöneticisi kapatma isteğiyle (Alt+F4 / WM_DELETE_WINDOW) uygulamanın gerçekten kapandığını doğrular ve `target/screenshots/viewer.png` + `welcome.png` ekran görüntülerini üretir; CI bunları `veilpdf-screenshots` artifact'ı olarak yükler. X11’de ayrı pencere yöneticisi başlık çubuğu beklenir; CSD zorlanmaz.
- Otomatik güncelleme `ureq` (rustls) ile GitHub `/releases/latest` yönlendirmesini HEAD isteğiyle denetler; indirme sonrası `.deb` arşiv başlığını doğrular ve kurulumu `pkexec /usr/bin/env DEBIAN_FRONTEND=noninteractive /usr/bin/apt-get install -y --no-install-recommends <paket>` ile yapar.
- Test fixture'ları `scripts/gen_fixtures.py` ile yeniden üretilebilir (`tests/fixtures/sample.pdf`, `tests/fixtures/heavy.pdf`, `tests/fixtures/links_qr.pdf`, `tests/fixtures/book_pages.pdf`). `links_qr.pdf` URI linkleri, reddedilmesi gereken `javascript:`/dahili linkleri ve açıklamasız bir QR kodu içerir; `book_pages.pdf` 3 numarasız ön sayfadan sonra alt kenarda basılı 1–4 numaralarını taşır (PDF − 3).

### GitHub Actions

`.github/workflows/ci.yml` her push/PR'de `debian:bookworm` konteynerinde bağımlılıkları kurar, PDFium'u indirir, testleri, başsız GUI testini ve `.deb` paketini üretir; `.deb`'i artifact olarak yükler. `v*` etiketi atıldığında GitHub Release oluşturup `.deb`'i ekler. Yerel makinede podman/konteyner gerekmez.

## Bilinen sınırlar (v0.1)

- Metin seçimi, kopyalama, arama, not çizme, açıklama, form doldurma ve yazdırma yoktur (tasarım gereği kapsam dışı).
- Parola korumalı PDF'ler için parola girişi yoktur; anlaşılır bir hata bildirimi gösterilir.
- Yalnızca Linux (X11 / Cinnamon hedefli) içindir; Windows/macOS desteklenmez.
- Gerçek ETAP 23 donanımında dokunmatik sürücü ve performans testi saha testine bağlıdır.

## Lisans

VeilPDF kaynak kodu **MIT** lisanslıdır (`LICENSE`). Pakete gömülen PDFium ikilisi ve kullanılan üçüncü taraf bileşenler için `THIRD-PARTY-NOTICES.md` ve paket içindeki `/usr/share/doc/veilpdf/` dosyalarına bakın.
