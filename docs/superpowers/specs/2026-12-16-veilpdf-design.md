# VeilPDF — Tasarım Dokümanı

Tarih: 2026-12-16
Durum: Onaylandı (kullanıcı sohbeti, 2026-12-16)

## Amaç ve neden

Pardus 23 (Ay Yıldız, depo adı `yirmiuc`) ve Pardus ETAP 23 akıllı tahtalarında
derslerde PDF göstermek için kullanılacak; Rust + libadwaita ile yazılmış, Okular
alışkanlığındaki öğretmenlerin zorlanmadan kullanacağı, aşırı hızlı ve dokunmatik
dostu bir PDF okuyucu. Okular'ın sürekli aşağı kaydırma düzeni ve yerleşimi referans
alınır; görünüm libadwaita'dır.

## Hedefler

- Pardus 23 / ETAP 23 üzerinde (Debian 12 Bookworm tabanı, glibc 2.36, GTK 4.8.3,
  libadwaita 1.2.2, Cinnamon 5.6 / X11 ağırlıklı) sorunsuz açılmak.
- Okular tarzı sürekli dikey kaydırma: üst araç çubuğu, solda Küçük Resimler +
  İçindekiler paneli, ortada gri zemin üzerinde alt alta sayfalar, altta ince durum
  çubuğu. Varsayılan zoom "Genişliğe Sığdır".
- Dokunmatik: tek parmakla sürükleyip ataletle kaydırma (dokunmatiği fare gibi
  bildiren sürücülerde de), büyük düğmeler, iki parmak pinch (destekleyen tahtalarda,
  dokunulan noktayı sabit tutar), tam ekranda üst kenardan açılan geçici kontrol çubuğu.
- Yüksek kalite + akıcılık: yüksek çözünürlüklü görseller ve çok yüksek zoom'da
  (metin dâhil) donma/kasma olmadan, vektör netliğinde çizim.
- Metin seçimi, kopyalama, arama, not alma, düzenleme yok; sayfalar yalnızca piksel
  olarak çizilir, etkileşim sadece kaydırma/zoom/gezinme.
- Uygulama içinden "Varsayılan PDF okuyucu yap" eylemi (karşılama ekranı ve menü).
- Modern, Rust olduğu belli olan özgün bir logo ve uygulama ikonu.
- GitHub CI'da (public repo `veilzon/veilpdf`) Debian 12 konteynerinde derlenip
  test edilen `.deb` paketi; etiketlerde GitHub Release.

## Kapsam dışı (v1)

- Metin seçimi/kopyalama, arama, not çizme, açıklama, form doldurma, yazdırma, imza.
- Çoklu sekme, çoklu pencere, döndürme, çift sayfa / kitap görünümü.
- Windows/macOS, Wayland'a özel ek özellikler, Flatpak/Snap.
- Şifreli PDF'ler için parola girişi (hata mesajı gösterilir; sonraki sürüm).

## Kısıtlar

- Yerel makinede podman/konteyner kullanılmayacak; hedef sistem uyumluluğu GitHub
  Actions'daki `debian:bookworm` işiyle garanti edilir.
- Rust + gtk4-rs + libadwaita-rs; GTK 4.8 / libadwaita 1.2 API sınırı
  (`gtk4` özellikleri `v4_8`, `libadwaita` özellikleri `v1_2`).
- PDFium motoru `pdfium-render` ile kullanılır; `libpdfium.so` pakete gömülür.
- 2 GB RAM, 2 GHz sınıfı zayıf CPU ve zayıf GPU'lu ETAP donanımı hedeflenir.

## Yaklaşımlar

1. **Poppler (poppler-glib) + Cairo** — Pardus 23'te hazır; ancak sürüm 22.12 eski,
   Okular'ın yavaş hissinin kaynağı ve ağır görselli sayfalarda yavaş kalıyor.
   Kullanıcı itirazı ve hız hedefi nedeniyle elendi.
2. **hayro (saf Rust)** — Tek bağımsız ikili ve hızlı; ancak 0.x, bozuk dosyalarda
   panic/OOM riski, font/şeffaflık eksikleri ve karşılaştırmalarda PDFium'un
   gerisinde kaldığı sayfalar var. Ana motor yapılmadı.
3. **PDFium (seçilen)** — Chrome'un motoru; açılış, vektör, görsel ve tarama
   sayfalarında hızlı ve tutarlı, uyumluluğu yüksek. `libpdfium.so` pakete gömülür,
   ek sistem bağımlılığı yoktur. Rust tarafında `pdfium-render` kullanılır.

## Mimari kararlar

### İş parçacıkları ve sahiplik

- GTK ana iş parçacığı yalnızca arayüz, düzen, jest ve doku kompozisyonu yapar.
- Tek bir PDFium işçi iş parçacığı tüm PDFium çağrılarını yapar (PDFium iş parçacığı
  güvenli değildir). İşçiye komutlar kanaldan gider; sonuçlar (ham BGRA piksel
  tamponları) ana iş parçacığına döner, orada `GdkMemoryTexture`'ya sarılır.
- Belge nesli (`generation`) sayacı ile eski belgeye ait geç gelen sonuçlar atılır.
- İstenen render listesi ana iş parçacığında hesaplanır, öncelik sırasıyla işçiye
  gönderilir; yeni liste eskisinin bekleyen kuyruğunu değiştirir. İşçi her işten
  sonra güncel kuyruğa bakar.

### Çok çözünürlüklü sayfa gösterimi (donmama + netlik)

- **Sanal tuval:** Sayfa yerleşimi (pt cinsinden boyutlar, zoom) önceden hesaplanır;
  her sayfa için GTK widget'ı oluşturulmaz. Yalnızca görünür sayfalar ve döşemeler
  çizilir.
- **Temel ön izleme (base):** Her sayfa için sabit genişlikte (≈900 px) düşük
  çözünürlüklü ön izleme, belge açılınca/görünür olunca üretilir. Kaydırma ve zoom
  sırasında anında gösterilen katman budur; asla boş sayfa beklenmez.
- **Döşemeler (tile):** Görünür alan, ekran pikseli çözünürlüğünde 512×512 px'lik
  döşemelere bölünür. Döşemeler `FPDF_RenderPageBitmapWithMatrix` ile yalnızca ilgili
  bölge için çizilir; sayfanın tamamı yüksek çözünürlükte hiçbir zaman bitmap'e
  dönüştürülmez. Metin/vektör her zoom seviyesinde yeniden vektör olarak çizilir;
  görseller PDFium tarafından yumuşak ölçeklenir.
- **Jest sırasında:** Sürükleme/pinch/tekerlek sırasında yalnızca temel katman ve
  mevcut döşemeler kompozit edilir; net döşemeler jest bitince (≈100 ms debounce)
  ekran merkezine yakınlık sırasına göre istenir. Döşeme anahtarı:
  `(sayfa, sütun, satır, scale_q)`.
- **Bellek bütçesi:** Temel önbellek ≈40 MB, döşeme önbelleği ≈64 MB; LRU ile
  boşaltılır, görünür öğeler korunur. PDFium görsel önbelleği
  `FPDF_RENDER_LIMITEDIMAGECACHE` ile sınırlanır.
- **Döşeme boyutu:** 512 px başlangıç; CI/ölçüm sonuçlarına göre 384–512 arasında
  ayarlanabilir.

### Girdi ve gezinme

- Özel tuval widget'ı (`gtk::Widget` alt sınıfı, `snapshot` ile `append_texture`).
- `GestureDrag` ile tek parmak/fare sürükleme + atalet (hız örnekleme, sürtünmeli
  tik animasyonu); `GestureZoom` ile pinch; `EventControllerScroll` ile tekerlek
  (Ctrl+tekerlek imleç noktasına zoom); `GtkGestureClick` ile tam ekran üst
  kenar dokunuşu.
- Zoom: `FitWidth`, `FitPage`, `Custom(yüzde)`; adımlı düğmeler; odak noktası
  korunarak çapa hesaplanır. %25–%1000 aralığı. `scale_factor` (DPR) dikkate alınır.
- Sayfa navigasyonu: üst çubuktaki `‹ [12] / 48 ›` alanı (numaraya yazıp Enter),
  küçük resim/içindekiler tıklaması, klavye kısayolları (PageUp/Down, oklar, Home/End,
  +/−, Ctrl+0 genişliğe sığdır, Ctrl+1 %100, F5/F11 tam ekran, Esc, Ctrl+O).
- Tam ekran: başlık çubuğu, durum çubuğu ve kenar çubuğu gizlenir; üst ortadaki
  yüzer kontrol çubuğu (‹ sayfa ›, −, yüzde, +, çık) 3 sn sonra gizlenir, üst kenara
  dokununca/ fare gelince görünür. Ekran uykusu D-Bus `org.freedesktop.ScreenSaver`
  Inhibit ile (varsa) engellenir.

### Arayüz

- `AdwApplication`, `AdwApplicationWindow`, üstte `AdwHeaderBar` (veya 1.2 uyumlu
  eşdeğeri): kenar çubuğu düğmesi, "Aç", belge adı, sayfa gezgini, zoom −/yüzde
  menüsü/+, tam ekran, menü (Varsayılan PDF okuyucu yap, Kısayollar, Hakkında).
- `AdwFlap` ile açılır/kapanır kenar çubuğu: "Sayfalar" (küçük resim listesi, sabit
  satır yüksekliği, görünür aralık için tembel küçük resim) ve "İçindekiler"
  (PDF yer imlerinden ağaç, girintili). Geçerli sayfa vurgulanır.
- Karşılama ekranı: logo, "VeilPDF", büyük "PDF Aç" düğmesi, "Varsayılan PDF
  okuyucu yap" düğmesi/durumu, son açılan dosyalar (en fazla 6, config'te saklanır).
- Dokunmatik hedefler ≥ 44–48 px; simgeler sembolik ve net. Koyu/açık tema
  `AdwStyleManager` ile otomatik; tuval zemini temaya göre koyu/açık gri.
- `.desktop`: `Exec=veilpdf %U`, `MimeType=application/pdf;application/x-pdf;`,
  `Icon=io.github.veilzon.VeilPdf`, `DBusActivatable` yok (X11/Cinnamon uyumu).

### Varsayılan PDF okuyucu

- Uygulama içi eylem: sistemde `.desktop`/ikon kurulu değilse kullanıcı dizinine
  (`~/.local/share/applications`, `~/.local/share/icons/hicolor`) kopyalar; ardından
  `xdg-mime default io.github.veilzon.VeilPdf.desktop application/pdf` çalıştırır
  (gerekirse `gio mime` yedeği) ve `xdg-mime query default application/pdf` ile
  doğrular. Sonuçtoast/durum metniyle bildirilir; düğme durumu güncellenir.

### Logo

- `data/icons/io.github.veilzon.VeilPdf.svg` (512×512): koyu lacivert/grafit
  yuvarlatılmış kare zemin, Rust turuncusu dişli çember, Ferris'tan esinlenmiş
  yengeç (kıskaçlar + gözler) tarafından tutulan beyaz PDF sayfası, katlanmış köşe,
  "PDF" rozeti, ince kod/ızgara dokusu. Modern, katmanlı, gradient ve yumuşak
  gölgeli; basit bir harf/ikon değil. `rsvg-convert` ile 16/32/48/64/128/256/512 px
  PNG'lere ve hicolor temasına kurulur.

## Paketleme ve CI

- Depo: `https://github.com/veilzon/veilpdf` (public).
- `.github/workflows/ci.yml`: `debian:bookworm` konteynerinde:
  1. Rust stable + `libgtk-4-dev libadwaita-1-dev build-essential pkg-config curl
     ca-certificates desktop-file-utils appstream xvfb dbus-x11 binutils file`
  2. Sabitlenmiş PDFium (`chromium/8206`, `pdfium-linux-x64.tgz`, SHA-256
     doğrulamalı) indirme, `vendor/pdfium/libpdfium.so`.
  3. `cargo test --release` (birim + PDFium entegrasyon testleri), `cargo build --release`.
  4. `--self-test` başsız GUI açma testi (Xvfb) ve sentetik ağır PDF ölçüm çıktısı.
  5. `scripts/build-deb.sh` ile `.deb` üretimi; artifact yükleme; `v*` etiketinde
     GitHub Release'e ekleme.
- `.deb` yerleşimi: `/usr/bin/veilpdf`, `/usr/lib/veilpdf/libpdfium.so`,
  `/usr/share/applications/io.github.veilzon.VeilPdf.desktop`,
  `/usr/share/icons/hicolor/...`, `/usr/share/metainfo/...`, lisanslar.
- PDFium yolu çalışma anında şu sırayla bulunur: `VEILPDF_PDFIUM_PATH`, çalıştırılabilir
  dosyanın yanı (`../lib/veilpdf/libpdfium.so`, `./libpdfium.so`),
  `/usr/lib/veilpdf/libpdfium.so`, `/usr/lib/x86_64-linux-gnu/libpdfium.so`.

## Test stratejisi

- Birim: yerleşim/zoom çapası, döşeme ızgarası ve öncelik, LRU bütçesi, zoom adımları,
  sayfa meta verisi.
- Entegrasyon (PDFium): test fixture PDF'leri ile açma, sayfa sayısı/boyutu, temel
  render (renk yönü ve boyut), döşemelerin birleştirilmiş hâlinin tam sayfa
  render'ıyla uyumu (yüksek zoom'da yön/ölçek doğruluğu), çok sayfalı belge, bozuk
  dosya hatası, içindekiler çıkarımı.
- GUI duman testi: Xvfb altında pencere açma, belge yükleme, sayfa değiştirme, zoom,
  tam ekran, `--self-test` ile otomatik çıkış.
- Performans: sentetik yüksek çözünürlüklü görselli + yoğun metinli PDF ile döşeme
  süreleri ve bellek kullanımı raporlanır; kabul kriteri: tam sayfa yüksek
  çözünürlüklü bitmap ayrılmaması (maks. döşeme boyutu) ve jest sırasında render
  kuyruğuna yeni ağır iş eklenmemesi.
- Gerçek ETAP 23 donanım testi kullanıcı tarafından okulda yapılır.

## Yapıcıya kalanlar

- Kesin Rust modül düzeni, crate sürüm sabitlemeleri ve `pdfium-render` ham API
  çağrılarının ayrıntıları.
- Döşeme boyutu, debounce süresi, sürtünme katsayısı ve önbellek bütçelerinin
  ölçümle ince ayarı (başlangıç değerleri yukarıda).
- Logo SVG'sinin son sanatsal rötuşları ve CI'da SHA-256 sabitinin doldurulması.
