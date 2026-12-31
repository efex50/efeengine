# Büke Dil ve Çalışma Zamanı Mimarisi (`buke_lang`)

> İngilizce çeviri: [buke_lang_en.md](buke_lang_en.md). Bu dosya asıl metindir; ikisini senkron tutun.
>
> Büke *yazmak* için [docs/buke/SKILL.md](../docs/buke/SKILL.md) içindeki kısa, bağlantılı notları okuyun (yapay zekâ ajanları için de yazıldı, İngilizce); bu belge tasarımı anlatır.

Durum: Tasarım ve Doğrulanmış Mimari Spesifikasyonu (v1.2, 2026-11-25: GC ve REPL tasarımı gözden geçirildi, kod referansları doğrulandı; bkz. Bölüm 8)  
Hedef: `efeengine` (`efevm` + `efevm-jit` + `efemod` + `wasm32`) üzerinde çalışan, Python ve GDScript sözdizimine sahip, güvenli (sandboxed), yüksek performanslı **genel amaçlı** dil; aynı zamanda oyun/mod dili ve **REPL geliştirici konsolu** dili.  
Dosya uzantısı: `.buke`

> **Uygulama durumu (2026-12-26): B0–B6, editör entegrasyonu dışında tamamlandı.** B3: f-string'ler, kutulanmış struct ve vektörler, kalıtım, `super` ve `is T` ile düz sınıflar, closure'lar, prelude (`map`, `filter`, `sorted`, `items.sort`), `bytes` ve modlar arası kopya ABI. B4: `efescript run program.buke`. B5: `await`, `spawn_task` ve `efescript debug program.buke`. B6: dil sunucusu. Editörden `.buke` script oluşturup çalıştırmaya başlanmadı. B3–B6 tasarımı: `docs/reports/2026-12-25-buke-b3-b6.md`.

---

## 1. Motivasyon ve Tasarım İlkeleri

`efeengine` halihazırda doğrulanabilir bir register sanal makinesine (`crates/efevm`), Cranelift tabanlı native JIT derleyicisine (`crates/efevm-jit`), `.efapi` tip/fonksiyon indeksine ve `.efmod` paketleme sistemine sahiptir. Buna karşın `crates/efescript/src/compiler/` altında yalnızca eski prototipten kalma 3 dosya vardır (`mod.rs`, boş AST tipleri ve 465 satırlık bir sembol lexer'ı); çalışan yüksek seviye bir derleyici henüz yoktur. Oyun ve mod mantığı bugün ya düşük seviye `.efa` assembly ile ya da harici Rust/C → WASM (`efe-wasm`) araç zinciriyle yazılmaktadır.

**Büke**, Roblox benzeri bir UGC/mod platformunda geliştiricilerin harici derleyici kurmadan, doğrudan editör içinden veya paketleyiciden saniyeler içinde oyun yazabilmesi için tasarlanmıştır.

### 7 Temel Mimari Kural

1. **`.efvm` İkili Formatı ve Komut Seti Değişmez:** Büke, mevcut `.efvm` v2 ikili formatına derlenir (yeni opcode veya yeni `.efvm` bölümü eklenmez). `efevm`'e yalnızca küçük, format dışı çalışma zamanı API'leri eklenir (bkz. B0). GC kök haritaları gibi derleyici meta verileri `.efvm` dışında, `BukeHeap` / oturum yanında tutulur. Böylece yorumlayıcıda, `efevm-jit` (Cranelift) üzerinde ve tarayıcıda (`wasm32-unknown-unknown`) doğrudan çalışır.
2. **Hibrit Yürütme (Sayılar VM'de, Nesneler Host'ta):**
   - Sayısal işlemler (`int`, `float`, `bool`), kontrol akışı (`if`, `while`, `for`, `match`), yerel değişkenler ve bilinen yapısal tipler doğrudan `efevm` register ve opcodelarıyla çalışır (**0 host çağrısı**, JIT'te ~0.47 ns/komut).
   - `str`, `bytes`, `List`, `Dict`, `class` örnekleri ve `closure` ortamları script belleğinde ham pointer olarak **tutulmaz**; motorun Rust tarafındaki modüle özel yığınında (`BukeHeap`) **64-bit jenerasyonlu handle** olarak yönetilir.
3. **Kademeli Tip Sistemi (*Gradual Typing*):** GDScript 2.0 ve Python tip ipuçları gibi hem dinamik (`var x = 10`) hem statik (`var hiz: float = 120.0` veya `var hiz := 120.0`) yazımı destekler. Tip bilindiğinde kutulama (*boxing*) ve etiket kontrolü tamamen kalkar.
4. **Host → VM Geri Çağrı (*Re-entrancy*) Yasağına Tam Uyum:** `efevm` kuralı gereği bir host fonksiyonu çalışırken aynı modülün VM örneğine geri çağrı yapamaz (`SPEC.md` Bölüm 7; `ScriptHost::run_inner` çalışırken `slot.instance` `None` yapılır). Büke tüm dinamik metot çağrılarını ve operatör aşırı yüklemelerini **host çözümleme + VM `call_indirect`** deseniyle çözer.
5. **Paralel Lane İzolasyonu (Sıfır Kilit):** `BukeHeap` global bir `Mutex` içinde değil, doğrudan `ModuleSlot` içinde (`Option<BukeHeap>`, *eklenecek alan*) yaşar; REPL'de ise `ReplSession` içinde (Bölüm 5.6). `Scripting::run_phase`'in paralel lane yürütmesi (`compute_lanes`) hiçbir kilit çekişmesi (*lock contention*) olmadan çalışmaya devam eder; modüller arası `provide` çağrılarında `ScriptHost::current` otomatik olarak hedef modüle geçtiği için her modül yalnızca kendi yığınını görür.
6. **Sıfır Pointer, Paniksiz Host ve Kesin Kota Güvenliği:** Script kodu hiçbir zaman ham bellek adresi görmez. `efevm-jit` üzerinde Cranelift çerçevelerinde unwind tablosu bulunmadığından (`h_host_call` `extern "C"`'dir), `buke.*` host fonksiyonları **asla panikleyemez** (`unwrap`/indeksleme yasaktır; tüm hatalar `Err(Trap::Host(...))` döner).
7. **Tek Gerçek Kaynak `.efapi` ve Yalın Sandık (`crates/buke`):** `efeengine-core`, CLI/LSP/LZMA-yazıcı bağımlılıklarını taşımamak için `efescript`'e bağımlı değildir. Bu nedenle `.buke` derleyicisi `crates/efa` gibi yalın ve `wasm32` uyumlu ayrı bir **`crates/buke`** sandığında yaşar; hem motor (`efeengine-core`) hem de araç zinciri (`efescript`) bu sandığı kullanır.

---

## 2. Sözdizimi ve Dil Özeti (Python + GDScript Sentezi)

Büke; Python'un okunabilir girintili yapısını (`:` + girinti, `#` yorumları), koleksiyon literallerini ve `f-string` ifadelerini alır; ancak Python'un oyun geliştirmede hataya açık `global`/`nonlocal` kapsam kuralı yerine GDScript'in açık `var` / `const` / `func` bildirimlerini ve motor dekoratörlerini (`@component`, `@script`, `@event`, `@provide`) kullanır.

### 2.1. Değişkenler, Sabitler ve Tipler

```python
# Sabitler (derleme zamanında katlanır)
const YERCEKIMI: float = 980.0
const HARITA_BOYUTU = Vec2(640.0, 480.0)

# Dinamik tip (64-bit NaN-boxed `Any`)
var durum = "hazir"

# Açık statik tip (kutulamasız, saf VM register'ı)
var can: int = 100
var hiz: float = 220.5

# Tip çıkarımı (`:=` ile sağ taraftan statik tip belirlenir)
var ivme := 12.0          # float (f64)
var aktif := true         # bool (i32)
```

**Yerleşik Tipler:**
- **Değer Tipleri (VM Register / Stack-Scratch, Host Heap kullanmaz):**
  - `int` (statik: `i64`; dinamik `Any` içinde 48-bit işaretli tamsayı, taşmada otomatik kutulu `i64`)
  - `float` (`f64`; motor bileşen sınırlarında otomatik `f32` dönüşümü)
  - `bool` (`true` / `false`)
  - `null` (boş değer; Python'daki `None` karşılığı)
  - `Entity` (64-bit `hecs::Entity` kimliği)
  - Matematik/Motor Yapıları: `Vec2`, `Vec3`, `Vec4` ve API indeksindeki struct'lar (derleyici tarafından register üzerinde düz skaler alanlara açılır — *SROA*)
- **Referans Tipleri (`BukeHeap` üzerinde yaşar, izlemeli GC ile toplanır):**
  - `str` (UTF-8, değişmez/immutable)
  - `bytes` (bayt dizisi, `.efmod` asset okuma/yazma için)
  - `List` / `List[T]` (`[1, 2, 3]`)
  - `Dict` / `Dict[K, V]` (`{"altin": 50, "elmas": 2}`)
  - `class` örnekleri ve `Callable` / lambda kapanışları (*closures*)

### 2.2. Kontrol Akışı ve Fonksiyonlar

```python
func hasar_hesapla(taban: float, zirh: float = 0.0, kritik: bool = false) -> float:
    var net := max(taban - zirh, 1.0)
    if kritik and net > 0.0:
        net *= 2.0
    elif net == 0.0:
        return 0.0
    return net

func durum_metni(kod: int) -> str:
    match kod:
        0:
            return "Bekliyor"
        1, 2:
            return "Saldiriyor"
        _:
            return f"Bilinmeyen ({kod})"
```

- Mantıksal operatörler: `and`, `or`, `not`, `in`, `is` (tür kontrolü: `if x is Dusman:`).
- Döngüler: `while kosul:`, `for i in 0..10:` (tahsisatsız tamsayı aralığı), `for oge in liste:`, `for anahtar, deger in sozluk:`, `break`, `continue`, `pass`.
- **Anonim fonksiyonlar (`fn`) ve iç içe `func` (kapanışlar / closures):**
  - Tek satırlık ifade/deyim: `var filtre := fn(x: int) -> bool: x > 10` veya `var artir := fn(x: int) -> int: return x + 1`.
  - Girintili blok (bir atama sağ tarafı, `return` değeri veya alan başlatıcısında):
    ```python
    func sayac_uret(baslangic: int):
        var n := baslangic
        func ilerlet(adim: int = 1) -> int:
            n += adim
            return n
        return ilerlet

    var s := sayac_uret(10)
    s()        # 11
    s(5)       # 16
    ```
  - **Hücre (cell) ile yakalama:** Değiştirilebilir yakalanmış yerel değişkenler ve parametreler (struct/vektör yerelleri dahil), tanımlayan fonksiyon ve bunlara erişen tüm kapanışlar arasında paylaşılan bir `HeapObj::Cell` içinde yaşar; değişmez yereller ve `self` değer olarak yakalanır; geçişli (transitive) yakalamalar ara kapanışlardan iletilir.
  - **Her döngü turunda taze hücre:** Yakalanan döngü değişkenleri (`for` aralığı, `for-in`, iki değişkenli `for`, `events.read` ve `while` gövdesi yerelleri) her turda yeni bir hücre alır:
    ```python
    var fns: List[Callable] = []
    for i in 0..3:
        fns.push(fn() -> int: i)
    # fns[0]() == 0, fns[1]() == 1, fns[2]() == 2
    ```
  - **Özyinelemeli yerel `func` ve `super`:** İç içe adlandırılmış `func`, kapanış oluşturulmadan önce hücresini ayırır; bu sayede kendi kendini çağırabilir (`Closure -> Cell -> Closure` döngüleri GC tarafından toplanır). Metot içindeki kapanışlar `self` değerini ve `super.method(...)` için tanımlayan sınıfı korur. Kapanışlar `@script` metotlarında, alan başlatıcılarında ve REPL girişlerinde çalışır.
  - **Daraltma güvenliği:** Bir kapanışın atama yapabileceği yakalanmış yerellerde akış duyarlı `is` tip daraltması korunmaz.
  - **Çok satırlı REPL:** `check_input`, iç içe `func` tanımlarını ve girintili `fn` bloklarını kabul eder. (`()`, `[]` ve `{}` içinde satır sonları bastırıldığı için çok satırlı bir `fn` bloğunu çağrı argümanı olarak geçmeden önce bir değişkene atayın.)

### 2.3. Sınıflar (`class`) ve Kalıtım

```python
class Canli:
    var ad: str
    var can: float = 100.0

    func init(ad: str, can: float = 100.0):
        self.ad = ad
        self.can = can

    func vur(miktar: float):
        self.can = max(self.can - miktar, 0.0)

class Boss(Canli):
    var faz: int = 1

    func vur(miktar: float):
        super.vur(miktar * 0.5)
        if self.can < 50.0:
            self.faz = 2
```

- **Tekli kalıtım** (*single inheritance*): Sınıf şemaları derleme zamanında düzleştirilir (*flattened slot layout*). Üst sınıfın alan indeksleri alt sınıfta korunur; bu sayede `self.can` erişimi kalıtım derinliğinden bağımsız olarak sabit `O(1)` slot indeksidir.
- Dinamik alan ekleme (`obj.rastgele_alan = 5`) varsayılan olarak **kapalıdır** (yazım hatalarını yakalar ve bellek düzenini sabit tutar). Dinamik anahtarlar için `Dict` kullanılır.
- **Dağıtım ve varsayılanlar:** Yapıcılar `buke.new_obj` ile nesneyi ayırır, alan başlatıcılarını üst sınıftan alta bildirim sırasıyla bir kez çalıştırır (değiştirilebilir varsayılanlar her nesne için taze oluşturulur; tipli ilkel, vektör ve struct alanlar sıfır, `str`/`List`/`Dict` boş, sınıf ve `Callable` alanlar `null` başlar ve `null` iken erişildiğinde/çağrıldığında tuzak atar), ardından `init` zincirini çalıştırır (üst sınıfta `init` varsa ilk deyim `super.init(...)` olmalıdır). Sanal çağrılar metot slotu üzerinden dağıtılır (tam sınıf kanıtlanırsa doğrudan çağrı yapılır) ve `super.method(...)` yeniden dağıtmadan doğrudan sözlüksel üst sınıf uygulamasını çağırır.
- **Bağlı metotlar, çağrılabilirler ve `Any` alıcılar:** `obj.method` okumak, `obj` üzerinde güçlü tutamaç taşıyan bir bağlı metot üretir. Yakalamasız üst düzey fonksiyon adları `Callable` değer olarak kullanılabilir. Dinamik çağrılar taze argüman `List`'i ile tek tip `(i64 context, i64 argv) -> i64` `$dyn` trambolinlerini kullanır (varsayılan argümanları trambolin doldurur; dinamik çağrılarda anahtar sözcük argümanları reddedilir). `Any` alıcılarda `x.method(args)` çalışma zamanında kullanıcı metotları / çağrılabilir alanlar (`resolve_attr_call`) ile yerleşik `List`/`Dict`/`str` metotları arasında karar verir; `x.field = v` örneklerde yerinde yazar (`set_attr`, geçici `Any` üzerinde de geçerlidir), değer tiplerinde ise `with_attr` geri yazımını kullanır (geçici değerlerde tuzak atar).
- **Tip testleri ve daraltma:** `is` / `is not`, `null`, yerleşik skalerler, `str`, `bytes`, `Entity`, `Vec2`/`Vec3`/`Vec4`, adlandırılmış struct'lar, `List`, `Dict`, `Callable` ve sınıf kalıtım testlerini destekler (parametreli `List[T]`/`Dict[K, V]` testleri reddedilir). Yalnızca yalın yerel adlar `if x is T:` dallarında (ve tek testli `if x is not T: ... else:` dallarında) daraltılır; atama veya iç blok/döngü mutasyonunda daraltma geçersizleşir; global, oturum ve öznitelik ifadeleri daraltılmaz.
- **`@script` uyumluluğu ve REPL kimliği:** `@script` sınıfları aynı sınıf tanımlayıcı, slot ve dağıtım altyapısını kullanır; `HeapObj::ScriptInstance` (`self` üzerinde `List` uyumlu), eski varsayılan/alan sırası ve `(i64 entity, f32 dt, i64 state) -> i64` dışa aktarım ABI'sini korur (`ready` yalnızca oluşturmada çalışır, `update` o çağrıda çalışmaz) ve artık vektör, struct, sınıf ile `Callable` alanlara izin verir. REPL'de sınıflar ve dinamik hedefler yalnızca eklenir: yeniden tanımlama yeni kimlikler atar, eski örnekler/bağlı metotlar/fonksiyon referansları eski kodu ve düzeni korur, `Player` yeniden tanımlandıktan sonra `old is Player` `false` olur, oturum çağrıları geç bağlanır ve `@script` REPL'de reddedilir.

### 2.4. ECS, Mod ve Motor Entegrasyonu (Uçtan Uca Örnek)

```python
from engine import world, events, input, time, log, Transform
import ui

# 1) Mod bileşeni: Derleyici manifest'e otomatik [[meta.component]] kaydı üretir
@component
class HizBileseni:
    vx: f32 = 0.0
    vy: f32 = 0.0

# 2) Mod olayı: .efvm Section 13 (structs/events) ve Section 14'e otomatik kaydedilir
@event
class AltinToplandi:
    miktar: i32
    x: f32
    y: f32

# 3) Diğer modlara açılan fonksiyon (.efvm Section 13 `provide`, kopya ABI)
@provide
func toplam_skor() -> i64:
    """Toplam skoru dondurur."""
    return skor

var skor: int = 0

# Mod yüklendiğinde bir kez çalışır (`init` export)
func init():
    log.info("Oyun basladi!")

# Her karede bir kez çalışır (`frame(dt)` export)
func frame(dt: float):
    for ev in events.read(AltinToplandi):
        skor += ev.miktar

# 4) Varlığa (Entity) bağlanan davranış (`engine.script.attach` + `Script.state` köprüsü)
@script
class Oyuncu:
    var atilma_suresi: float = 0.0

    func ready(entity: Entity):
        log.info(f"Oyuncu hazir: {entity}")

    func update(entity: Entity, dt: float):
        if self.atilma_suresi > 0.0:
            self.atilma_suresi -= dt

        var tr := world.get(entity, Transform)
        if tr == null:
            return

        var hiz := 180.0
        if input.key_down("LShift") and self.atilma_suresi <= 0.0:
            hiz = 420.0
            self.atilma_suresi = 0.8

        if input.key_down("D"):
            tr.position.x += hiz * dt
        if input.key_down("A"):
            tr.position.x -= hiz * dt

        world.set(entity, tr)
```

---

## 3. Değer Temsili (Değer Semantiği ve NaN-Boxing)

### 3.1. İki Katmanlı Temsil

| Bağlam | `efevm` Karşılığı | Açıklama |
|---|---|---|
| Statik `int` | `ValType::I64` | Tam 64-bit işaretli tamsayı, sıfır etiketleme |
| Statik `float` | `ValType::F64` (veya bileşen alanında `F32`) | IEEE-754 kayan noktalı sayı, sıfır etiketleme |
| Statik `bool` | `ValType::I32` | `0` veya `1` |
| Statik `Entity` | `ValType::I64` | Tam 64-bit `hecs::Entity::to_bits()` |
| Statik `Vec2`/`Vec3` | 2 veya 3 adet `ValType::F32` register'ı | Yerel değişkenlerde yığın tahsisi yapılmaz (*SROA*) |
| Dinamik `Any` (veya `str`/`List`/`Dict`/`class`) | `ValType::I64` (64-bit NaN-Box) | Aşağıdaki bit düzeniyle tek register'da taşınır |

> **Register Sınırı Notu:** `efevm-jit` içinde `MAX_JIT_REGISTERS = 4096` sınırı vardır (`crates/efevm-jit/src/compile.rs`). Büke MIR register tahsisçisi ölçeklenebilirlik için ömrü biten geçici register'ları yeniden kullanır ve fonksiyon başına register sayısını bu sınırın çok altında tutar.

### 3.2. 64-Bit NaN-Boxing Bit Düzeni (`Any`)

IEEE-754 `f64` formatında üst 13 biti `1` olan değerler *Quiet NaN* uzayıdır. Büke tüm gerçek `f64` NaN sonuçlarını tek bir pozitif kanonik QNaN değerine (`0x7FF8_0000_0000_0000`) sabitler; negatif işaretli QNaN uzayını (`0xFFF8_...` – `0xFFFF_...`) ise etiketli değerler için kullanır:

```text
63          51 50   48 47                                             0
┌─────────────┬───────┬────────────────────────────────────────────────┐
│ 1 1111111111│1 TTT  │               48-bit Payload                   │
└─────────────┴───────┴────────────────────────────────────────────────┘
  Negatif QNaN   Tag
   (12 bit)    (4 bit, üst bit=1)
```

| Üst 16 Bit (`u16`) | Etiket (`TTT`) | Anlamı | 48-Bit Payload |
|---|---|---|---|
| `< 0xFFF8` | — | **Unboxed `f64`** | Doğrudan IEEE-754 `f64` bitleri (`0x7FF8_0000_0000_0000` kanonik NaN dahil) |
| `0xFFF8` | `0` | **`null`** | `0` |
| `0xFFF9` | `1` | **`bool`** | `0` (`false`) veya `1` (`true`) |
| `0xFFFA` | `2` | **Küçük `int` (`i48`)** | 48-bit işaretli tamsayı (`±140.7 trilyon`); oyun sayaçları ve indeksler için host çağrısız |
| `0xFFFB` | `3` | **Sembol (`SymId`)** | Derleme zamanında intern edilmiş 32-bit alan/metot kimliği |
| `0xFFFC` | `4` | **Callable (`FuncRef`)** | 32-bit `.efvm` `table` indeksi + 16-bit arity özeti (kapanışsız fonksiyonlar) |
| `0xFFFD` | `5` | **Ayrılmış** | İleride genişletme için ayrılmış |
| `0xFFFE` | `6` | **Zayıf Handle (`Weak`)** | `20-bit slot_idx \| 28-bit generation` (GC'de kök sayılmaz) |
| `0xFFFF` | `7` | **Güçlü Heap Handle (`Obj`)** | `20-bit slot_idx \| 28-bit generation` (`BukeHeap` nesnesi) |

> **Neden 20 + 28 bit:** `max_objects` varsayılanı `262_144` (2¹⁸) olduğu için 20-bit slot indeksi (≈1 M nesne) yeterlidir. 16-bit jenerasyon bir slot 65 536 kez yeniden kullanıldığında sarar ve eski bir handle sessizce yeni nesneyi gösterir; 28 bit bu durumu pratikte imkânsız kılar.
>
> **Uyarı:** Statik `int` register'ları etiketsizdir; `[-2^48, -1]` aralığındaki negatif `i64` değerlerinin üst 16 biti de `0xFFFF`'tir. Bu yüzden register'lar **asla tahmini (conservative) taranmaz**; GC yalnızca derleyicinin ürettiği kesin kök haritalarını kullanır (Bölüm 4.2).

### 3.3. Doğrulanmış Köşe Durumları ve Çözümleri

1. **`efevm-jit` NaN Payload ve `f64.neg` / `f64.copysign` Kuralı:**
   - `efevm-jit` içinde tüm VM register'ları Cranelift `I64` değişkenleridir; `mov`, `const.i64`, `select`, `global.get/set`, `i64.load/store` ve `i64.reinterpret_f64` 64 bitin tamamını değiştirmez.
   - Ancak x86-64 donanımında `0.0 / 0.0` veya `sqrt(-1.0)` `0xFFF8_0000_0000_0000` (negatif QNaN = `null` etiketi!) üretir. Ayrıca `efevm-jit` içinde `f64.neg` doğrudan 63. biti ters çevirdiği için (`compile.rs:1196`) pozitif kanonik NaN'ı (`0x7FF8_...`) `0xFFF8_...` etiketine dönüştürür!
   - **Kural:** Sonucu `Any` olarak kutulanacak **her** `f64` işleminden (`add`, `sub`, `mul`, `div`, `sqrt`, **`neg`**, **`copysign`**, vb.) sonra derleyici `f64.ne tmp, d, d` + `select res, tmp, 0x7FF8_0000_0000_0000, d_bits` üretir. Böylece hiçbir float işlemi `0xFFF8..0xFFFF` etiket uzayına sızamaz.
2. **64-bit `hecs::Entity` ve Büyük `i64` Tamsayılar:**
   - `hecs::Entity::to_bits()` tam 64 bit (32-bit jenerasyon + 32-bit indeks) kullandığı için 48-bit payload'a sığmaz.
   - Statik tipli `e: Entity` ve `n: int` değişkenleri ham `i64` register'da yaşar (kayıpsız, sıfır maliyet).
   - Dinamik `Any` içine konduğunda ise `Entity` ve 48 biti aşan `i64` değerleri `BukeHeap` içinde hafif `HeapObj::Entity(u64)` ve `HeapObj::Int64(i64)` hücrelerine kutulanır (`0xFFFF` handle).

---

## 4. Host Bellek Mimarisi (`BukeHeap`) ve Çöp Toplama

### 4.1. `ModuleSlot` İçi İzole Yığın ve Yaşam Döngüsü

`crates/core/src/engine/scripting/host.rs` içindeki her `ModuleSlot` (`host.rs:51`), kendi `Option<BukeHeap>` ve `Vec<WaitingFiber>` alanlarına sahip olur (*eklenecek alanlar*; bugün yoklar):

```rust
pub struct BukeHeap {
    slots: Vec<Slot>,                 // Jenerasyonlu nesne tablosu
    free_head: u32,                   // Serbest slot listesi (O(1) tahsis)
    classes: Vec<ClassDesc>,          // Modülün kayıtlı sınıf şemaları ve vtable'ları
    used_bytes: usize,                // Anlık bellek kullanımı (kota kontrolü için)
    max_bytes: usize,                 // Grant'tan gelen üst sınır (varsayılan: 16 MiB)
    max_objects: u32,                 // Grant'tan gelen nesne sınırı (varsayılan: 262_144)
    gc_threshold: usize,              // Bir sonraki GC'yi (yield) tetikleyen eşik
}

enum HeapObj {
    Free { next: u32 },
    Int64(i64),
    Entity(u64),
    Str(Box<str>),
    Bytes(Vec<u8>),
    List(Vec<u64>),                   // Elemanlar NaN-boxed `Any` (u64)
    Dict(IndexMap<DictKey, u64>),     // Ekleme sırasını korur (deterministik iterasyon!)
    Instance { class_id: u32, fields: Box<[u64]> },
    Closure { table_idx: u32, captures: Box<[u64]> },
    BoundMethod { recv: u64, table_idx: u32 },
}
```

> **Kritik `ModuleSlot` Yaşam Döngüsü Kuralı (`mods.rs` uyumu):**
> `Scripting::modules` içindeki `ModuleSlot` kayıtları asla vektörden silinmez (`ModuleId` kalıcıdır).
> - **`unload_now` (`mods.rs:479`):** `slot.instance = None` yanında **mutlaka `slot.buke_heap = None` ve `slot.waiting_fibers.clear()`** çalıştırarak belleği anında serbest bırakır.
> - **Yerinde Hot-Reload (`reload_module`, `mods.rs:507`):** Aynı `ModuleSlot`'u korur ve `system.rs:59-66` `Script.state = 0` yapar. Bu nedenle `reload_module` **yalnızca yeni modül başarıyla derlenip bağlandıktan sonra** eski `buke_heap` ve `waiting_fibers` alanlarını sıfırlar (başarısız derlemede eski modül ve yığını kesintisiz çalışmaya devam eder).

### 4.2. Bellek Yönetimi: Yield Tetiklemeli Kesin (Precise) İzlemeli GC

> **v1.2 değişikliği:** v1.1'deki "etiket korumalı RC + frame-sonu yedek sweep" kaldırıldı. Nedenleri: (a) derleyicinin her kopyalama, üzerine yazma, erken dönüş ve trap yolunda `retain`/`release` üretmesi en çok hata çıkaran kısımdır; (b) register'ların tahmini taranması `rc` sayaçlarını bozabilir (Bölüm 3.2 uyarısı); (c) genel amaçlı kullanımda (`efescript run`, REPL) "kare sonu" yoktur, GC çalışmanın ortasında da yapılabilmelidir.

**Neden host çağrısında register okumak yetmez (doğrulandı):**
- Yorumlayıcıda register'lar `FiberStack::regs` içindedir (`efevm/src/backend.rs:37-46`), ama `invoke_host` (`backend.rs:111-156`) yığını `Caller`'a (`efevm/src/imports.rs:24-31`) vermez; `func`/`pc`/`fp` yerel değişkenlerde önbelleklidir ve host çağrısından önce kaydedilmez (`interp.rs:174-196`, `412-424`).
- `efevm-jit`'te her VM register'ı bir Cranelift SSA değişkenidir (`compile.rs:414`) ve yalnızca soğuk askıya alma yollarında belleğe yazılır (`Fc::spill`, `compile.rs:636-655`, `825`, `965`). Host çağrısı sırasında `rt.stack` eskidir (`helpers.rs:119-142`). Bunu düzeltmek her çağrıda tüm register'ları dökmeyi ve gölge çerçeve tutmayı gerektirir: GC neredeyse hiç çalışmasa bile her çağrı bedel öder.

**Tasarım:**
1. Hızlı yolda hiçbir ek maliyet yoktur: `retain`/`release` yok, ek register dökümü yok, Cranelift değişikliği yok.
2. Bir `buke.*` tahsisi yumuşak GC eşiğini (`gc_threshold`) aştığında host tahsisi tamamlar (`max_bytes` altında pay bırakılır), `pending_gc = true` yapar ve **`Ok(HostOk::Yield)`** döner. Bu mevcut askıya alma mekanizmasıdır (`interp.rs:428-431`, `efevm-jit/src/compile.rs:816-849`, `efevm-jit/src/backend.rs:154-156`): JIT tüm yerel çerçeveleri `FiberStack`'e yazar.
3. `ScriptHost::drive()` (`host.rs:522-549`) artık `&mut Instance` sahibidir ve tüm kökleri **kesin** olarak izler:
   - askıya alınan fiber'in ve tüm `waiting_fibers`'ın her çerçevesi `(func, pc, regs)` (*eklenecek*: salt okunur `Instance::fiber_frames(fiber)`),
   - modül global'leri (`Instance::global`, `instance.rs:485`),
   - `frame.world` içindeki ve henüz birleştirilmemiş `ScriptHost::script_state` içindeki (`host.rs:186`) `Script.state` değerleri,
   - REPL'de oturum ortamı `Dict`'i (sabitlenmiş kök).
4. Hangi register'ın nesne tuttuğunu derleyicinin ürettiği **`(func, pc) → register bit haritası`** söyler. Bu harita `.efvm` dışında, `BukeHeap` yanında tutulur (Kural 1 korunur). İşaretlenmeyen nesneler süpürülür, ardından fiber aynı `drive()` döngüsünde sürdürülür.
5. Tek bir büyük tahsis sert `max_bytes` sınırına çarparsa: önce GC denenir, yine sığmazsa `Err(Trap::Host("buke: heap limit exceeded"))`. (İsteğe bağlı: `pc`'yi `pc + 1` yerine `pc` olarak kaydeden küçük bir `HostOk::RetryAfterYield`.)
6. Kare sonunda (`Scripting::leave`, `mod.rs:586`) aktif çerçeve olmadığı için aynı izleme ucuzca da çalıştırılabilir (despawn edilen varlıkların `Script.state` nesneleri burada toplanır).
7. Döngüsel referanslar izlemeli GC'de sorun değildir; `Weak` handle'lar kök sayılmaz ve hedefleri süpürülünce jenerasyon uyuşmazlığıyla `null` okunur.

`Slot` buna göre sadeleşir:

```rust
struct Slot {
    generation: u32,                  // 28 bit kullanılır (Bölüm 3.2)
    mark: bool,
    kind: HeapObj,
}
```

> **Not:** Mevcut `Instance::fiber_registers(fiber)` (`instance.rs:443`) yalnızca en içteki çerçeveyi (`s.regs[s.fp..]`) döndürür; kesin izleme için çerçeve sınırlarını da veren `fiber_frames` gerekir.

---

## 5. Derleme ve `efevm` Alçaltma (*Lowering*) Mimarisi

### 5.1. Derleyici Boru Hattı (`crates/buke`)

```text
 .buke kaynak dosyaları (`efa::asm::FileSource` / bellek tamponu) + .efapi indeksleri
        │
        ▼
  1. Lexer          Girinti üretimi (INDENT / DEDENT / NEWLINE), `#` yorumları, f-string parçalama
        │
        ▼
  2. Parser         Hata kurtarmalı (error-recovering) AST üretimi (LSP için eksik kodda bile AST döner)
        │
        ▼
  3. Çözümleyici    `import` grafiği, sınıf kalıtım düzleştirme, `.efapi` fonksiyon/bileşen/olay bağlama
        │
        ▼
  4. HIR & Tipler   Kademeli tip çıkarımı, `@component` / `@event` / `@provide` / `@script` genişletme
        │
        ▼
  5. MIR            Register havuzu tahsisi, SROA (`Vec2`/`Vec3`), GC kök bit haritaları (`(func, pc) → register`)
        │
        ▼
  6. Codegen        `efevm::ModuleBuilder` → `CompiledBuke { module: efevm::Module, components: Vec<Value> }`
                    (`names.funcs`, `names.regs` ve `lines` hata ayıklama bölümleri eksiksiz doldurulur)
```

### 5.2. Host → VM Re-entrancy Yasağını Aşmak: Çift Giriş Noktası Deseni

1. **Doğrudan Çağrı (`call f`):** Hedef fonksiyon veya sınıf metodu derleme zamanında biliniyorsa doğrudan kendi tipli imzasıyla çağrılır.
2. **Evrensel Dinamik Trampolin (`call_indirect`):** Dinamik çağrılabilen her fonksiyon ve metot için `.efvm` `table` bölümüne **tek ve sabit imzalı** bir sarmalayıcı eklenir:
   ```text
   DYN_SIG = (recv_or_env: i64, argc: i32, argv_off: i32) -> (result: i64)
   ```
   - Tüm dinamik hedefler aynı `FuncType` kanonik kimliğini paylaştığı için `IndirectCallTypeMismatch` oluşmaz.
   - Çağırıcı argümanları VM lineer belleğindeki argüman yığınına (`argv_off`) `i64.store` ile yazar (0 host çağrısı).
   - `buke.resolve_call(hedef, sym_id)` çağrılır; host yalnızca `(table_idx: i32, bound_recv: i64)` çiftini döndürür.
   - Çağırıcı VM içinde `call_indirect DYN_SIG, table_idx` çalıştırır; sarmalayıcı `argc` ve varsayılan argümanları işleyip asıl fonksiyonu çağırır.
   - **Özel operatörler (`__add__`, `__eq__`, `__str__`):** İki sayısal `Any` VM içinde doğrudan işlenir; nesnelerde `buke.binop(op, a, b) -> (status_or_table_idx: i32, val_or_recv: i64)` çağrılır (`status == 0` ise yerleşik `str`/`List` sonucu hazırdır; `status >= 0` ise döndürülen `table_idx` ile VM `call_indirect` yapar).

### 5.3. Dekoratörlerin Doğrulayıcı (`verify.rs`) ve Paketleyici Kuralları

- **`@component` → `manifest.meta["component"]` Birleştirme:**
  - Yeni bir `.efvm` bölümü icat edilmez. `crates/buke` derleyicisi `CompiledBuke::components` içinde doğrudan `efemod::components` JSON şemasına (`name`, `doc`, `tracked`, `fields`) uygun kayıtlar üretir.
  - Paketleme (`efescript::pack_dir`, `efa::mod_folder`) ve çalışma zamanı klasör yükleme (`packages.rs::build_folder`) aşamasında bu kayıtlar `prep.manifest.meta["component"]` dizisine eklenir (`mod.toml` içindeki elle yazılmış bileşenlerle isim çakışması varsa derleme hatası verilir) ve `prep.manifest.validate()` çalıştırılır. Böylece `ModPolicy::grant` (`packages.rs:101`) ve `efemod::components::api_fragment` (`efemod/src/components.rs:176`) hiçbir değişiklik gerekmeden `@component` sınıflarını görür.
- **`@provide` ve `@event` → Section 13 (`verify_interface`) Uyumluluğu:**
  - **Yalnızca Kopya ABI Tipleri:** Bir modülün `BukeHeap` handle'ı (`0xFFFF_...`) başka bir modülde geçersizdir ve `efevm::ApiType` içinde `Any` yoktur. Bu nedenle `@provide` fonksiyon parametreleri ve dönüş tipleri yalnızca kopya ABI tiplerini (`int`, `i32`, `i64`, `u32`, `float`, `f32`, `f64`, `bool`, `Entity`, `str`, `bytes`, `BukeVec2`/`BukeVec3`/`BukeVec4` üzerinden `Vec2`/`Vec3`/`Vec4` ve kayıtlı adlı struct'lar) kabul eder; `List`/`Dict`/`Any`/keyfi `class` ve `mod:<id>/Name` bileşenleri derleme zamanında reddedilir.
  - `str`, `bytes`, vektör veya struct parametre/dönüşlü `@provide` fonksiyonları için derleyici Section 13 kurallarına uygun bir `$provide` sarmalayıcısı üretir (argümanları `0x4500..=0x54FF` alanından içe aktarır, değişebilir `bytes` parametrelerini yalnızca normal dönüşte geri yazar, struct değer semantiğini koruyarak scratch alanını değiştirmez ve skaler olmayan dönüşleri sondaki `__buke_out_str`/`__buke_out_bytes`/`__buke_out_struct` tamponuna yazar).
  - `verify_interface` Kural 2 ve 9 boş `doc` dizgilerini reddettiğinden, docstring yazılmamış `@provide` ve `@event` bildirimleri için derleyici otomatik özet docstring üretir.
  - `@provide` fonksiyonları içinde `await` kullanılması derleme zamanında yasaklanır (`provides.rs` senkron sonuç bekler).
  - Oyun scriptlerinde (`LoadInput::Buke`, mod olmayan) `@provide` kullanılması derleyici/yükleyici tarafından net bir mesajla reddedilir (`ScriptError::NotAMod`).

### 5.4. `.efvm` Lineer Bellek Düzeni (`engine.*` Köprüsü)

> **v1.2:** 64 KiB varsayılan, mod'lar için yeterlidir; genel amaçlı kod ve REPL için bellek boyutu ayarlanabilir olmalıdır (`memory.min_pages` gerektiğinde büyür). 8 KiB'lık string köprüsünden büyük veriler (ör. büyük bir dosyayı `bytes` olarak okumak) parça parça aktarılır.

Mevcut motor fonksiyonları (`engine.world.get/set`, `engine.events.send/read`, `engine.log.info`, `ui.set_text`) `(ptr, len)` veya `&Struct` beklediği için her Büke modülü **1 sayfa (64 KiB)** lineer bellek bildirir:

```text
0x0000 .. 0x00FF   Ayrılmış (null-pointer koruma bölgesi)
0x0100 .. 0x04FF   1 KiB Marshal & Component Scratch (bileşen ve olay struct kopyalama tamponu)
0x0500 .. 0x24FF   8 KiB Dinamik Çağrı Argüman Yığını (`argv` stack, `global g_arg_sp` ile izlenir)
0x2500 .. 0x44FF   8 KiB Dinamik String / Bytes Köprü Tamponu (`buke.str_export` ile geçici aktarım)
0x4500 .. 0x54FF   4 KiB Section 13 `provide` Scratch Bölgesi (8-bayt hizalı, `offset = 17664`)
0x5500 ..          Sabit veri segmenti (değişmez string literalleri: `log.info("merhaba")` sıfır kopya!)
```

### 5.5. `@script` ve Coroutine (`await`) Entegrasyonu

- **`@script` Varlık Bağlantısı:** Derleyici `@script class Oyuncu` için `Oyuncu$entry(entity: entity, dt: f32, state: i64) -> i64` export fonksiyonunu üretir (`state == 0` ise `Oyuncu` örneği oluşturup `ready` çağırır, sonraki karelerde `state` doğrudan `self` handle'ıdır). `update` her karede senkron çalışır (`await` içeremez; arka plan akışı için `spawn_task` başlatabilir).
- **Coroutine (`await`) ve `TaskState`:**
  - Kooperatif görevler `buke_rt::TaskState` tarafından yönetilen ve `buke_rt::resume_buke` ile sürdürülen `efevm::FiberId` değerlerine dayanır. `buke.sleep(sn)` / `buke.next_frame()` çağrısı `Suspend::Wait(Wake)` kaydedip `Ok(HostOk::Yield)` döner; `DriveOutcome::Waiting` fiber'i `TaskState::waiters` içinde tutarken `Done`, `Exit`, `Trap`, `OutOfBudget` ve `TaskLimit` çıkışları fiber'i hemen siler.
  - Her karede `ScriptHost::run_module_tasks`, geçersiz script sahipli görevleri iptal eder, hazır yığını köklenmiş biçimde `TaskState` içinde oluşturur (böylece GC bekleyen ve başlamamış her kökü izler) ve görevleri modülün ortak kare bütçesi altında oluşturulma sırasıyla sürdürür.

### 5.5.1. Kooperatif Görevler (`await` ve `spawn_task`)

Desteklenen işlemler derleyici içseli (*intrinsic*) olarak tanınır:

```python
from std import time  # veya motor script'lerinde `from engine import time`

func flash():
    print("acik")
    await time.sleep(0.25)
    print("kapali")
    await next_frame()
    await time.next_frame()

func main() -> int:
    spawn_task(flash)
    return 0
```

- `await` bir deyimdir (*statement*), değer üretmez. `time.sleep` içe aktarılmış `engine.time` veya `std.time` ad alanını kullanır, negatif/sonlu olmayan/temsil edilemeyen süreleri çalışma zamanında reddeder ve `0.0` değerini bir sonraki zamanlayıcı tikinde uyanma olarak yorumlar.
- `spawn_task(callable, ...args)`, çağrılabilir değeri (fonksiyon, closure veya bağlı metot) ve kutulanmış argüman `List`'ini kuyruğa ekler ve `null` döner. Başlatılan görevler bir sonraki tikte çalışmaya uygun hâle gelir.
- Bir modül `await` veya `spawn_task` kullandığında derleyici `LinkPlan` içinde dışa aktarılmayan, sentetik `$task: (i64 callable, i64 argv) -> ()` dağıtıcısını üretir ve indeksini `RuntimeMeta::task_dispatcher` alanına kaydeder. Görev kullanmayan modüller `$task` ve görev host importlarını üretmez.
- **Etki kısıtlamaları:** derleyici `may_suspend` ve `may_spawn` etkilerini doğrudan çağrılar, sanal geçersiz kılmalar (*override*), yapıcılar, alan ilkleyicileri, üretilen giriş noktaları ve prelude çağrıları üzerinde sabit noktaya (*fixed point*) kadar hesaplar ve yasak geçişli çağrıları çağrı zinciriyle birlikte bildirir:

| Bağlam | `await` | `spawn_task` |
|---|---|---|
| Görev gövdesi ve sıradan yardımcılar | Evet | Evet |
| Bağımsız (`standalone`) `main` | Evet | Evet |
| Motor `init`, `frame`, üst düzey ilkleyici | Hayır | Evet |
| `@script.ready`, `@script.update` | Hayır | Evet |
| `@provide` ve çağrı ağacı | Hayır | Hayır |
| Alan ilkleyicileri ve yapıcılar | Hayır | Hayır |
| Prelude geri çağrıları (`map`, `filter`, `sorted`, `list.sort`) | Hayır | Hayır |
| REPL | Hayır | Hayır |

- **Dinamik denetim:** bilinmeyen dinamik hedefler çalışma zamanında çağrı izin maskesiyle denetlenir. Görev kullanılan modüllerde yapıcılar, `@provide` sarmalayıcıları ve prelude dinamik çağrıları çalışmayı `buke.perm_push(0)` / `buke.perm_pop()` ile sarar; giriş sarmalayıcıları (`$init`, `$frame`, `@script`) maskeyi `SPAWN` ile sınırlar. İzin yığını yalnızca daraltma yapabilir (asla yetki yükseltmez) ve trap dâhil bağlam her geri yüklendiğinde temizlenir.
- **`await` boyunca yerel tip daraltma:** `if x is T:` daraltması yakalanıp değiştirilmeyen yerel değişkenlerde `await` boyunca korunur; globaller, öznitelikler ve closure tarafından değiştirilen yakalanmış değişkenler askı sırasında başka bir görevce değiştirilebileceğinden dışlanır.
- **Bağımsız zamanlayıcı:** `efescript run`, `main`'i bir görev olarak çalıştırır (`$main` bekleyebilir), monotonik saat kullanır (boşta dönmek yerine en erken son zamana kadar iş parçacığını uyutur), aktif zamanlayıcılarla birlikte kare bekleyicileri 60 Hz hızında dengeler, program `main`'in dönüş koduyla bitmeden önce tüm görevleri tamamlar, tek bir talimat bütçesini tüm görevlerle paylaşır ve `std.exit(code)`, trap veya bütçe bitiminde kalan tüm görevleri derhâl iptal eder.
- **Varsayılan sınırlar:** modül başına 64 canlı/kuyrukta görev, tik başına 32 başlatma/sürdürme, görev başına 16.384 kayıt ve 256 çağrı çerçevesi, modül başına toplam 1.048.576 tutulmuş görev kaydı yuvası. Bkz. `examples/coin_dash_buke/scripts/tasks_demo.buke`.

### 5.6. REPL Geliştirici Konsolu (`ReplSession`)

Konsol her girişi tek satırlık, çoğunlukla tipsiz koddur (`world.get(e, Transform)`, `for e in world.query(Dusman): print(e)`). Bu yüzden `Any`, `print`/`repr` ve bileşenlere isimle erişim (tip kaydı, ROADMAP 3.4) ilk kilometre taşına aittir.

**Neden `reload_module` kullanılamaz (doğrulandı):** `reload_module` (`mods.rs:507-626`) yeni bir `Instance` bağlar (`mods.rs:517`; `Instance::new` global'leri ve lineer belleği sıfırlar, `instance.rs:95-137`), tüm modülü yeniden JIT'ler (`mods.rs:619`), eski örneği düşürür (bekleyen tüm fiber'ler gider) ve `pending_init = true` ile `init`'i yeniden çalıştırır (`mods.rs:624`). Ayrıca tüm oturumu her girişte baştan derlemek toplamda `O(N²)` sürer ve heap'teki `FuncRef`/`Closure`/`BoundMethod` tablo indeksleri ile `class_id`'ler kayarsa **yanlış fonksiyon sessizce çağrılır**: tüm dinamik çağrılar aynı `DYN_SIG`'i paylaştığı için `call_indirect` tip kontrolü (`interp.rs:393-397`, `compile.rs:932-935`) kaymayı yakalayamaz.

**Neden tek modül:** Girişler ayrı modüllere bölünürse `snippet2 -> snippet1 -> snippet2` gibi her geri çağrı döngüsü host re-entry yasağına takılır (`run_inner` çalışırken `slot.instance = None`, `host.rs:447-454`; `RunError::Busy`, `mod.rs:613-635`).

**Tasarım:**
1. **Ayrı `ReplSession`:** `reload_module` ve `ScriptCache` atlanır (tek seferlik modül baytları 64 MiB `MEMORY_CAP`'i, `cache.rs:17`, doldurmasın). Oturum kendi `BukeHeap`'ine, sabitlenmiş GC kökü olan oturum ortamı `Dict`'ine (Python'daki `globals()`) ve kalıcı bir `ModuleData` oluşturucusuna sahiptir.
2. **Yalnızca yeni girişi derle, sona ekle:** Her giriş, oturum sembol tablosuna karşı derlenir; yeni `efevm::Function`'lar, `table` girdileri ve `class_id`'ler **yalnızca sona eklenir**, mevcut indeksler asla yeniden numaralanmaz. Heap'teki eski `FuncRef`, `Closure`, `BoundMethod` ve `Instance` nesneleri sonsuza dek geçerli kalır.
3. **Geç bağlama:** `func foo` veya `class Bar` yeniden tanımlanırsa yeni bir `table_idx` / `class_id` alınır ve oturum `Dict`'indeki `"foo"` / `"Bar"` güncellenir. Üst seviye çağrılar `Dict` üzerinden çözülür; daha önce oluşturulmuş kapanışlar ve örnekler eski kodlarını/düzenlerini korur.
4. **Yorumlayıcı arka ucu:** Oturum `jit = false` ile çalışır (her girişte tüm fonksiyonları Cranelift ile yeniden derlememek için); JIT yalnızca açıkça istenirse (`OptLevel::None`).
5. Her giriş yalnızca yeni dışa aktarılan `$repl_eval_k()` fonksiyonunu çalıştırır; `init` asla yeniden çalışmaz. Statik veri sayfayı aşarsa `memory.min_pages` büyütülür (veya REPL string literalleri doğrudan `BukeHeap`'te intern edilir).
6. REPL üst seviyesinde `await` yasaktır (veya modül değiştirilmeden önce `waiting_fibers` açıkça iptal edilir): `FiberStack` ham `(func, pc)` indeksleri tutar ve yeni örneğe taşınamaz.
7. **Güvenilir bağlam:** Konsol güvenilir (trusted) bir yuvada çalışır: tüm ad alanları, dosya okuma, her varlığı inceleme. Mod'lar sandbox'ta kalır (ses ve video script katmanlarındaki trusted/mod ayrımıyla aynı). Yayın (release) derlemelerinde konsol kapatılabilir.
8. **Hatalar:** Satır ve imleç gösteren hata mesajları; bir trap oturumu öldürmez, heap ve değişkenler kullanılabilir kalır.
9. Konsolun yeri: debug menüsü (F5), ROADMAP 6.4'teki açık "REPL pane" maddesi.

### 5.7. Standart Kütüphane ve Prelude

Re-entry yasağı yüzünden script kodunu geri çağıran yerleşik fonksiyonlar (`list.sort(key = ...)`, `sorted`, `map`, `filter`, `Dict` anahtarlarında kullanıcı tanımlı `__eq__`/`__hash__`) host fonksiyonu **olamaz**. Bunlar Büke ile yazılıp bytecode'a derlenen bir **prelude** (`crates/buke/src/prelude.buke`) olarak bağlanır:

- `map(f, items: List) -> List` — her eleman için `f(x)` sonuçlarından yeni bir liste döndürür.
- `filter(f, items: List) -> List` — `f(x)` doğru olan elemanlardan yeni bir liste döndürür.
- `sorted(items: List, key = null) -> List` — kararlı (stable) aşağıdan yukarı birleştirmeli sıralama (merge sort) ile yeni bir sıralı liste döndürür.
- `items.sort(key = null)` — `items` listesini aynı kararlı birleştirmeli sıralama ile yerinde sıralar; `null` döndürür.

Hem `sorted` hem `items.sort`, `key` fonksiyonunu her eleman için tam bir kez çalıştırır ve hata (trap) durumunda `items` listesini değiştirilmemiş bırakır (`key` içindeki açık yan etkiler hariç). Derlenmiş dosyalarda yalnızca erişilen prelude yardımcıları bağlanır (prelude kullanmayan modüllerde kodlanmış baytlar değişmez ve `<prelude>` dosya kaydı eklenmez). REPL'de prelude ilk girişte bir kez kurulur; kullanıcı tanımları `map`, `filter` veya `sorted` adlarını gölgeleyebilir ve önceden kaydedilmiş bağlamalar bozulmaz. Prelude fonksiyonları hata ayıklama (debug) üstverisinde `synthetic: true` olarak işaretlenir; yığın izleri `<prelude>` içinden çağırana geri döner.

```python
var kareler := map(fn(x: int) -> int: x * x, [1, 2, 3, 4])      # [1, 4, 9, 16]
var ciftler := filter(fn(x: int) -> bool: x % 2 == 0, kareler)   # [4, 16]
var azalan := sorted(kareler, key = fn(x: int) -> int: -x)       # [16, 9, 4, 1]
ciftler.sort(key = fn(x: int) -> int: -x)                        # ciftler == [16, 4]
```

Genel amaçlı kullanım için `std.*` (dosya, zaman, matematik, string metotları) bağımsız çalıştırıcıda (`efescript run`) güvenilir ad alanı olarak sunulur.

---

## 6. `buke.*` Host Runtime API'si, İzinler ve Bütçe Muhasebesi

Motor, `HostRegistry<ScriptHost>` içine `buke` (v1, owner `engine`) ad alanını kaydeder.

> **Otomatik İzin Muafiyeti (`mods.rs` & `packages.rs`):**
> Mevcut `link()` (`mods.rs:125`, kontrol satır 134 civarı) ve `negotiate()` (`packages.rs:397`) fonksiyonları `grant.namespaces ∩ manifest.permissions.namespaces` dışında kalan her ad alanını reddeder. `.buke` modlarının `mod.toml` dosyasında her seferinde `"buke"` izni istemek zorunda kalmaması için `"buke"` ad alanı bu iki kontrolde (modülün kendi ad alanı gibi) yerleşik muaf tutulur. `buke.*` hiçbir dış G/Ç veya dünya erişimi sağlamaz; yalnızca modülün kendi izole `BukeHeap` belleğini yönetir.

| Grup | Fonksiyonlar | Açıklama |
|---|---|---|
| **GC** | `gc_collect()` (isteğe bağlı, yalnızca güvenilir script/REPL) | Elle tam toplama ister; normalde GC tahsis eşiğinde `HostOk::Yield` ile kendiliğinden çalışır (Bölüm 4.2) |
| **Kutu Dönüşümü** | `box_i64(v) -> i64`, `unbox_i64(a) -> i64`, `box_entity(e) -> i64`, `unbox_entity(a) -> entity`, `type_of(a) -> i32` | 48-bit aşan `i64` ve 64-bit `Entity` kutulama; `is` / `typeof` kontrolü |
| **Sınıf & Nesne** | `register_class(id, parent, nslots, meta_bytes)`, `new_obj(class_id) -> i64`, `get_slot(obj, slot) -> i64`, `set_slot(obj, slot, val)`, `get_attr(obj, sym) -> i64`, `set_attr(obj, sym, val)`, `is_instance(obj, class_id) -> bool` | `O(1)` slot erişimi ve kalıtım kontrolü |
| **Çağrı & Operatör** | `resolve_call(target, sym) -> (i32, i64)`, `new_closure(table_idx, ncap, argv_off) -> i64`, `closure_get(env, idx) -> i64`, `binop(op, a, b) -> (i32, i64)`, `unop(op, a) -> (i32, i64)` | Re-entrancy uyumlu dinamik çağrı, kapanış ve operatör yardımcıları |
| **Dizgi (`str`)** | `str_lit(bytes) -> i64`, `str_concat(a, b) -> i64`, `str_format(val, spec) -> i64`, `str_len(s) -> i64`, `str_slice(s, start, end) -> i64`, `str_export(s, dst_bytes) -> i64` | UTF-8 güvenli dizgi işlemleri, f-string biçimlendirme ve `engine.*` bellek köprüsü |
| **Liste (`List`)** | `list_new(cap) -> i64`, `list_len(l) -> i64`, `list_get(l, idx) -> i64`, `list_set(l, idx, val)`, `list_push(l, val)`, `list_pop(l) -> i64`, `list_remove(l, idx) -> i64` | Negatif indeks destekli (`l[-1]`) dinamik dizi |
| **Sözlük (`Dict`)** | `dict_new(cap) -> i64`, `dict_len(d) -> i64`, `dict_get(d, k, default) -> i64`, `dict_set(d, k, v)`, `dict_has(d, k) -> bool`, `dict_remove(d, k) -> bool`, `dict_iter_at(d, pos) -> (i32, i64, i64)` | Deterministik sıralı sözlük ve tahsisatsız indeksli iterasyon |
| **Coroutine** | `sleep(seconds: f32)`, `next_frame()` | `HostOk::Yield` ile aktif fiber'i `ModuleSlot::waiting_fibers` listesine alır |

### Güvenlik, Bütçe ve DoS Koruması

1. **Bellek Kotaları (`Grant` Uzantısı — `packages.rs`):**
   - `max_heap_bytes` (varsayılan: `16 MiB`)
   - `max_objects` (varsayılan: `262_144` canlı nesne)
   - `max_string_bytes` (tek dizgi üst sınırı: `1 MiB`)
   - `max_collection_len` (tek `List`/`Dict` eleman üst sınırı: `65_536`)
   - Sınır aşıldığında panik oluşmaz; `Err(Trap::Host("buke: heap limit exceeded"))` döner.
2. **Orantılı CPU Bütçesi Muhasebesi (`Caller::charge`):**
   - Mevcut `efevm` içinde `ModuleSlot::remaining` yalnızca `drive()` bittikten sonra güncellenir; aktif bütçe sayacı yorumlayıcıda yerel `budget: i64`, JIT'te ise `JitCtx::budget` içindedir.
   - `str_concat`, `str_fmt`, `list_remove` gibi `O(n)` maliyetli host çağrılarının aktif fiber bütçesinden anında düşebilmesi için `efevm::Caller<'a, H>` yapısına (`efevm/src/imports.rs:24`) küçük bir `charge(&mut self, units: u64)` sayacı *eklenir* (bugün yok); `invoke_host` (`efevm/src/backend.rs:130`) ve `h_host_call` (`efevm-jit/src/helpers.rs`, mevcut `h_copy`/`h_fill` `helpers::charge` mekanizmasıyla aynı şekilde) bu ek maliyeti doğrudan aktif bütçeden düşer. Böylece dev string/liste işlemleri bütçe bittiğinde standart `Exit::OutOfBudget` ile durdurulur.
3. **Jenerasyon Doğrulaması:**
   - `BukeHeap` içindeki her slot 16-bit `generation` tutar; silinmiş bir handle tekrar kullanılırsa `slot.generation != handle_gen` kontrolü `Err(Trap::Host("buke: stale object handle"))` döndürür.

---

## 7. Sandık Yerleşimi ve Uygulama Yol Haritası

| Sandık / Dosya | Rolü |
|---|---|
| **`crates/buke` (yeni, `no-fs`, `wasm32` uyumlu)** | `.buke` lexer, hata kurtarmalı parser, tip çözümleyici, MIR ve `efevm::ModuleBuilder` kod üreticisi (`CompiledBuke`). `efevm` dışında ağır bağımlılık almaz. |
| **`crates/efevm` (küçük, format dışı eklemeler)** | `Instance::fiber_frames(fiber)` (tüm çerçeveler: `func`, `pc`, register dilimi; kesin GC için), `Caller::charge(u64)` (host çağrısı ek bütçe maliyeti), coroutine için `drive()`'ın `Yield`'de fiber'i korumasına izin veren davranış. |
| **`crates/core/src/engine/scripting/buke_rt.rs`** | `BukeHeap`, NaN-box yardımcıları ve paniksiz `buke.*` host fonksiyonları; `efeengine-core` üzerinde `buke` (varsayılan açık) özelliği ile `LoadInput::Buke` ve `ScriptCache::compile_buke` desteği. |
| **`crates/efa/src/mod_folder.rs`** | `mod.toml` `[build] entry = "src/main.buke"` algılama ve `CompiledBuke::components` kayıtlarını `manifest.meta["component"]` içine birleştirme. |
| **`crates/efescript`** | Eski 3 boş `src/compiler/` iskeletinin temizlenmesi; `pack`, `build`, `run`, `debugger` (`buke_inspect` komutu) ve `lsp` (`Doc` içinde `.efa` / `.buke` yönlendirmesi) entegrasyonu. |

### Aşamalı Uygulama Planı (B0 – B6, v1.2: önce REPL)

> **Durum (2026-11-25):** B0 ve B1 uygulandı. B0: `fiber_frames`, `Caller::charge`, `BukeHeap`, `buke.*` ad alanı ve yield ile tetiklenen kesin GC (`crates/core/src/engine/scripting/buke_rt.rs`, `buke_api.rs`). B1: `crates/buke` (lexer, parser, kademeli tip denetleyici, kod üretici, REPL derleyicisi), `ReplSession` ve `Engine::load_buke` (`repl.rs`) ve hata ayıklama menüsündeki Console sekmesi. B1'de bu belgeden farklar: her fonksiyon VM düzeyinde tek tip bir `Any` ABI kullanır; `Vec2` yalnızca tipli yerel değişkendir (yazdırılamaz, saklanamaz); REPL içe aktarımlarını (tüm API dizini) ilk girdide sabitler; `Script.state` kökleri henüz izlenmez (B2).

> **B2 (tamamlandı, 2026-12-04):** `@provide`'ın bugün kabul ettikleri ve Bölüm 5'ten farkları:
> parametreler `int`/`i32`/`i64`/`u32`/`float`/`f32`/`f64`/`bool`/`Entity`/`str`; sonuç `str` dışında bunlardan biri ya da hiç (efevm yalnızca skaler sonuca izin verir). Aşağıdaki B3.4 `str`, `bytes`, vektör ve struct'ları ekler. `u32` modüller arasında `i32` olarak geçer; `i32`/`u32`'ye sığmayan bir sonuç trap verir. `str` argümanları `0x0100` adresindeki 1 KiB scratch'i paylaşır (Bölüm 5.4'teki `0x4500` bölgesi değil). Docstring (satırlara yayılabilen `"""..."""` de olur) provide'ın doc alanı olur. Başka bir modun bileşeni `from <mod id> import Ad` ile içe aktarılır.
>
> **B3.4 `bytes` ve modüller arası kopya ABI (uygulandı, 2026-12-26):**
> - **`bytes` (`Type::Bytes`):** `bytes(n)` sıfır dolgulu tampon ayırır, `bytes(str)` UTF-8 kodlar; `len`, `b.len()`, `is_empty()`, indeksleme (negatif indeksler dahil), yineleme (`int` üretir), `0..=255` aralığı denetlenen indeksli yazma, içerik eşitliği, `repr` (`b'...'`), `str(bytes)` (ve `f"{b}"`; `f"{b!r}"` ise `repr`) ile katı UTF-8 çözümleme desteklenir. Sona eklenen `buke.{bytes_new,bytes_from_str,bytes_import,bytes_export,bytes_update}` fonksiyonları `max_string_bytes` kotası, bayt çalışması ücretlendirmesi ve hata durumunda kısmi yazmama garantisi uygular.
> - **`@provide` kopya ABI:** parametreler ve dönüş tipleri skalerleri (`int`/`i32`/`i64`/`u32`/`float`/`f32`/`f64`/`bool`/`Entity`), `str`, `bytes`, kayıtlı adlı struct'ları (dış struct'lar kayıtlı sahiplerini korur; modun kendi `@event` struct'ları boş sahip kullanır; `Interface.structs` tekilleştirilir; `mod:<id>/Name` bileşenleri reddedilir) ve vektörleri (`Vec2`/`Vec3`/`Vec4`, kanonik `f64` tel struct'ları `BukeVec2`/`BukeVec3`/`BukeVec4` üzerinden, çakışma denetimi ve eşdeğer tanımlayıcıların yeniden kullanımıyla) destekler.
> - **Dönüş kodlaması ve scratch:** Bölüm 13 skaler dönüş zorunluluğunu koruduğu için skaler olmayan dönüşler sonda ayrılmış çıktı parametresine (`__buke_out_str: bytes -> i64`, `__buke_out_bytes: bytes -> i64`, `__buke_out_struct: &Name`) düşürülür. Büke çağırıcıları yalnızca tüm şekil eşleştiğinde mantıksal imzayı geri kurar; `.efa` ve diğer diller sıradan tampon tabanlı API'yi görür. Provider scratch alanı `0x4500..=0x54FF` (4096 bayt, 8-bayt hizalı) adresine taşındı. Tüm çağrı argümanları önce değerlendirilir, sonra 8 KiB köprünün (`0x2500..=0x44FF`) ayrık 8-bayt hizalı aralıklarına aktarılır; değişken boyutlu sonuç tamponları sıfırlanır ve `min(2048, kalan_köprü, kalan_provider_scratch)` ile sınırlanır. Taşma, negatif/tutarsız uzunluk ve geçersiz UTF-8 trap üretir; provider trap verdiğinde hiçbir şey geri kopyalanmaz.
>
> **F-string'ler (uygulandı, 2026-12-25):** `f"..."`, `f'...'`, `f"""..."""` ve `f'''...'''` dosya modüllerinde, `@script` sınıflarında ve REPL'de çalışır. Düz dizgilerle aynı kaçışlar ve `{{`/`}}` desteklenir. `{ifade}`, `str(ifade)` gibi dönüşür (struct/vektörler kendi repr yoluyla); `{ifade!r}` ise `repr` kullanır. Derleme zamanında denetlenen sıkı biçim belirtimleri: `[[fill]align][0][width][.precision][type]`, `align` olarak `<`/`>`/`^`, `type` olarak `f`/`d`/`x`, ve `width`/`precision <= 1000`. Belirtimler `buke.str_format(value, spec)` (`crates/buke/src/fmt_spec.rs`, `crates/core/src/engine/scripting/buke_fmt.rs`) üzerinden geçer; güvenilmeyen belirtimleri yeniden doğrular, `max_string_bytes` kotasını uygular ve bütçeden düşer. İç içe f-string'ler tırnakları değiştirerek iç içelik sınırına (96) kadar çalışır; uzun f-string'ler 200 yükseklik sınırına takılmamak için dengeli bir `str_concat` ağacıyla birleştirilir.
>
> **B4 bağımsız çalıştırıcı (uygulandı, 2026-12-26):** `efescript run program.buke [--budget N] [--memory-pages N] [--heap-bytes N] [--fs-root DIR] [--allow-stdin] [--api FILE]...` programı `buke::compile_standalone` ile derler (`$main: () -> i32` dışa aktarılır; önce üst düzey deyimler + `init()` bir kez, sonra isteğe bağlı `main()` çalışır; `frame`, `@script`, mod dekoratörleri, zorunlu `main` parametreleri ve `int`/`Any` dışı bildirilmiş `main` dönüş tipleri reddedilir; çalışma zamanında `null` veya `i32` aralığındaki `int` dışı dönüşler trap verir), doğrulanmış `RuntimeMeta` yükler ve `buke_rt::drive_gc` ile çalıştırır. Yetenekler varsayılan olarak kapalıdır (`--allow-stdin` olmadan `std.read_line` EOF görür; `--fs-root` olmadan `std.fs` `-2` döndürür; dizin tutamacına göreli, yarışa dayanıklı açma (`cap-std`) ve işlem başına 1 MiB / toplam 16 MiB sınırı uygulanır; kaynaktan `buke` / `buke.*` içe aktarımı reddedilir; `--api` girdileri yalnızca bildirim sağlar, çözülmemiş motor import'ları bağlama hatası verir). Bağımsız çalıştırmada `buke.*`, `std`, `std.time`, `std.fs` ve `std.math` (saf skaler fonksiyonlar) kayıtlıdır; Buke `print` ve `std.*` çıktıları tek bir 1 MiB sınırını paylaşır. Varsayılan sınırlar: 10.000.000 bütçe, 64 bellek sayfası, 16 MiB yığın, 262.144 canlı nesne, 1 MiB string/bytes, 65.536 koleksiyon elemanı, 512 çağrı derinliği, fiber başına 65.536 register. Çıkış kodları: `main`/`std.exit` kodu, derleme/bağlama/CLI hataları için 2, trap/bütçe bitimi için 3. `main` içinde `await` ve görev başlatma kullanılabilir (Bölüm 5.5.1).
>
> **B5.2 kaynak hata ayıklayıcı (uygulandı, 2026-12-26):** `efescript debug program.buke [--budget N] [--memory-pages N] [--heap-bytes N] [--fs-root DIR] [--api FILE]...`, komutları stdin üzerinden okuyan `BukeDebugger`'ı (`crates/efescript/src/debugger/{buke,buke_step,buke_cmd,inspect}.rs`) çalıştırır (`--allow-stdin` reddedilir; programın `std.read_line` çağrısı her zaman EOF görür). Yürütme yalnızca `Instance::step_units` ile çalıştırıcının kalan bütçesi üzerinden yapılır; çıktı, bütçe kullanımı ve işbirlikçi görev zamanlama sırası `run` ile birebir eşleşir ve `perm_stack` adımlar ile duraklamalar boyunca korunur. GC yield olayları şeffaftır, inceleme duraklamaları GC çalıştırmaz, sentetik sarmalayıcılar ve prelude çerçeveleri varsayılan olarak gizlenir (`bt all` hepsini gösterir) ve çağıran çerçeveler çağrı satırını/kapsamını gösterir. Komutlar: `break file:line`/`line`/`func` (çalıştırılabilir olmayan satırları reddeder, aynı satırdaki tüm çalıştırılabilir fonksiyonları bağlar), `delete`, `continue` (kırılma noktasını yeniden sınamadan önce mevcut komutu yürütür), `step`, `next`, `finish`, `stepi`, `bt [all]`, `frame [N]`, `locals`, `print` (canlı yereller, gölgelenmiş kapsamlar, globaller, hücre/yakalama değerleri, erişilemeyen yereller), `buke_inspect` (`buke_rt::inspect` üzerinde salt okunur, derinlik 4, çocuk 64, 16 KiB sınırı, döngü algılama), `tasks`, `task [N]` (askıdaki görevleri çalıştırmadan incelemek için seçer), `list`, `where`, `regs`, `mem`, `quit`, `help`. `.efa`/`.efvm` hata ayıklama değişmedi.
>
> **Sistem tarafı dekoratörleri (derleyici desteği A2, uygulandı, 2026-12-31):** `@server_system`, `@client_system` ve `@hybrid_system` üst düzey serbest fonksiyonları ve `@script` sınıflarını (`@script` ile iki sırada da) etiketleyebilir. Dekore edilmiş serbest bir fonksiyon tam olarak bir `float` veya `Any` kare delta parametresi alır, değer döndürmez (dönüş tipi bildirimi ve `return <değer>` yasaktır; yalın `return` ve değer döndüren iç içe fonksiyonlar serbesttir), `frame` ile aynı askıya alma/görev kurallarına uyar (`await` doğrudan veya dolaylı olarak yasaktır, `spawn_task` serbesttir, görev kullanılan modüllerde `buke.perm_push(EXEC_PERM_SPAWN)` / `buke.perm_pop()` ile sarılır) ve kendi adıyla `(f32) -> ()` imzalı bir sarmalayıcı dışa aktarır (`frame` için debug adı `$frame`, diğer fonksiyonlar için `<ad>$frame`). Dekore edilmiş bir `@script` sınıfı `(i64, f32, i64) -> i64` giriş export'unu etiketler (hem `ready` hem `update` için geçerlidir). Bir bildirimde en fazla bir taraf dekoratörü kullanılabilir ve argüman almaz; `func init`, sıradan sınıflar, `@component`, `@event`, `@provide`, metotlar, iç içe fonksiyonlar, fonksiyon/sınıf dışı bildirimler, ASCII olmayan adlar, 128 bayttan uzun adlar, 256'dan fazla sistem, bağımsız (`standalone`) mod ve REPL reddedilir. Dekore edilmiş `frame` kabul edilir ve `CompiledBuke::systems` içinde yer alır. Etiketlenmemiş `frame` ve `@script` girdileri `systems` listesine eklenmez ve bayt bazında aynı çıktıyı üretir. Bildirimler kaynak sırasıyla derleyiciye yerel `CompiledSystemKind` (`Frame`, `Entity`) ve `CompiledSide` (`Server`, `Client`, `Hybrid`) tipleriyle `CompiledBuke::systems: Vec<CompiledSystem>` alanında dışa aktarılır. `buke::analysis::Decl::side` ve LSP tamamlama/hover bu dekoratörü gösterir. Klasör derlemesi ve `efescript pack` bunları `.efmod` format 2 içine yazar; motor her sistemi kendi rolüne göre çalıştırır (`docs/MULTIPLAYER.md`).
>
> **B3.1 kutulanmış değerler (uygulandı, 2026-12-25):** `Vec2`/`Vec3`/`Vec4`, API struct'ları ve `OptStruct`, tipli yerel değişkenlerde skaler olarak açılmaya devam eder ve artık `Any`, parametreler, dönüş değerleri, modül globalleri (tek kutulanmış köklü global), oturum değişkenleri, `List` elemanları, `Dict` değerleri (anahtarlar unhashable kalır), `for` döngüleri, eşitlik (IEEE kayan nokta eşitliği), biçimlendirme (`print`, `str`, `repr`, `type_of`, f-string'ler) ve REPL sonuçlarında (`gen_eval` doğrudan kutulanmış değeri döndürür) `buke.value_box`/`value_unpack` ve `0x0500..=0x24ff` ham şerit aktarım tamponu üzerinden değişmez `HeapObj::Value` nesneleri olarak kutulanır/açılır. İç içe yazımlar `Place` (`codegen/place.rs`) ile alıcı/indeks/sağ tarafı bir kez değerlendirip yapraktan dışa `with_attr` ile geri yazar; `world.set`/`world.insert` ve dinamik `events.send`, `value_marshal` / `value_layout` ile doğrulayıp izin denetimli `engine.*` import'larını kullanmaya devam eder. `RuntimeMeta`, tekilleştirilmiş ve deterministik (REPL'de yalnızca eklenen) `symbols` ve `layouts` tablolarını taşır.

- **B0 — `efevm` Kancaları ve `BukeHeap` (`crates/efevm`, `crates/core`):** `Instance::fiber_frames` + `Caller::charge` eklenmesi; 64-bit NaN-box yardımcıları (20-bit slot / 28-bit jenerasyon), `BukeHeap` (jenerasyonlu slotlar, `str`/`List`/`Dict`, kota kontrolü), yield tetiklemeli kesin GC (Bölüm 4.2), `"buke"` izin muafiyeti ve `buke.*` host fonksiyonlarının birim + JIT paniksizlik testleri.
- **B1 — `crates/buke` Çekirdek Derleyici + REPL (ilk kilometre taşı):** Girinti duyarlı hata kurtarmalı lexer/parser; `Any` + statik tipler (NaN kanonikleştirme dahil); `str`, `List`, `Dict`; fonksiyonlar; `if`/`while`/`for`/`match`; `print`/`repr`; `engine.*` çağrıları; GC kök haritaları; `ReplSession` (Bölüm 5.6) ve debug menüsünde konsol. Sınıflar, kapanışlar, `@provide` ve coroutine'ler henüz yok.
- **B2 — `@script` ve Mod'lar:** `.efapi` bağlayıcı, `@script` (`Script.state` köprüsü), `@component`, `@event`, `@provide` (Section 13/14 kopya ABI sarmalayıcıları), `LoadInput::Buke`, `ScriptCache::compile_buke`, `efescript pack` ve `examples/coin_dash_buke`.
- **B3 — Sınıflar, Kapanışlar ve Dinamik Çağrılar:** `class` kalıtım düzleştirme, `O(1)` slot erişimi, `DYN_SIG` trampolinleri, `f-string`, `closure` ve prelude (Bölüm 5.7).
- **B4 — Genel Amaçlı Çalıştırıcı:** `efescript run` için `std.*`, ayarlanabilir bellek boyutu, `watch_source` hot-reload.
- **B5 — Coroutine (`await`) ve Hata Ayıklayıcı:** `ModuleSlot::waiting_fibers` + `drive()`'ın `Yield`'de fiber'i koruması (`await time.sleep(...)`), `names`/`lines` üzerinden satır bazlı `efescript debug` ve nesne inceleyici.
- **B6 — LSP ve Editör Entegrasyonu:** `efescript lsp` içinde `.buke` otomatik tamamlama / hover / anlık tanılamalar ve `efe-editor` / in-game editör üzerinden doğrudan `.buke` script oluşturup çalıştırma.

Büke, `crates/efescript/ROADMAP.md`'deki E6.1–E6.4 (dil tasarımı, lexer/parser, tip denetleyici, dil sunucusu) maddelerinin yerini alır.

---

## 8. Doğrulama Notları (2026-11-25)

Belgedeki kod referansları depoya karşı kontrol edildi.

**Doğru:** `MAX_JIT_REGISTERS = 4096` (`efevm-jit/src/compile.rs:67`), `f64.neg` 63. biti çevirir (`compile.rs:1196-1199`), `fiber_registers` (`instance.rs:443`), `run_inner` çalışırken `slot.instance = None`, `unload_now` (`mods.rs:479`), `reload_module` (`mods.rs:507`), `system.rs:59-66` `Script.state = 0`, `build_folder` (`packages.rs:716`), `ModPolicy::grant` (`packages.rs:101`), SPEC.md Bölüm 7 re-entry yasağı, `verify_interface` kural 2 ve 9, `provides.rs` senkron sonuç, `h_host_call` `extern "C"` (`helpers.rs:188`), `helpers::charge` (`helpers.rs:44`), `LoadInput`, `ScriptCache`, `ScriptError::NotAMod`, `run_phase`, `compute_lanes`, `resume_units`, `remove_fiber` ve örneklerdeki tüm `engine.*` / `ui.*` fonksiyonları.

**Düzeltildi:** `drive()` `host.rs:522-549`'dadır ve fiber'i her çıkışta siler; `link()` `mods.rs:125`; `negotiate()` `packages.rs:397`; `Caller` `efevm/src/imports.rs:24`'tedir (`backend.rs`'de yalnızca `invoke_host` var); `api_fragment` yolu `efemod::components::api_fragment`; `ScriptHost::current` bir metot değil `pub(crate)` alandır (`host.rs:196`).

**Henüz yok (eklenecek):** `crates/buke`, `buke_rt.rs`, `BukeHeap`, `ModuleSlot::buke_heap` / `waiting_fibers`, `Instance::fiber_frames`, `Caller::charge`, `Grant` bellek kotaları (`max_heap_bytes`, `max_objects`, `max_string_bytes`, `max_collection_len`; `Grant` `packages.rs:60`), `LoadInput::Buke`, `ScriptCache::compile_buke`, `examples/coin_dash_buke`.

## 9. Örnek: coin_dash (script ve mod yolu)

Bu bölüm coin_dash'in v1.2 tasarımında nasıl göründüğünü .efa örnekleriyle (`examples/coin_dash_scripts`, `examples/coin_dash_mods`) karşılaştırarak gösterir. Listeler tasarım taslağıdır (bazıları modun kendi dosyalarını içe aktarma ya da `Vec2` metotları gibi B3 özelliklerini kullanır); çalışan B2 sürümü `examples/coin_dash_buke`'dir.

### 9.1 Script yolu (oyun script'leri, coin_dash_scripts gibi)

Oyun kendi script'lerini yükler ve bunlar güvenilirdir: `mod.toml` yok, izin listesi yok, tüm namespace'ler erişilebilir. Dosyaların tamamı TEK bir modül oluşturur; bu yüzden tek bir heap'i paylaşırlar ve List, Dict ile sınıf nesnelerini birbirlerine serbestçe geçirebilirler. Rust tarafında oyun script'leri yükler ve `Player`'ı oyuncu entity'sine bağlar (`engine.script.attach`). Bir `.buke` dosyasını düzenlemek, `watch_source` üzerinden sıcak yeniden yüklemeyi tetikler.

```
examples/coin_dash_buke/
  src/lib.rs          engine.load("scripts/main.buke"), spawns entities, attaches scripts
  scripts/main.buke   rules: score, rounds
  scripts/player.buke
  scripts/coin.buke
  scripts/enemy.buke
```

```python
# scripts/player.buke
from engine import world, input, Transform, Sprite, Velocity
from game import texture, autoplay

const SPEED := 120.0

@script                       # attach to an entity: engine.script.attach(e, "Player")
class Player:
    var target := Vec2(0.0, 0.0)

    func ready(e: Entity):
        world.insert(e, Sprite(texture("player.png"), size = Vec2(16.0, 16.0), layer = 4))
        world.insert(e, Velocity())

    func update(e: Entity, dt: float):
        var dir := Vec2(0.0, 0.0)
        if input.key_down("D") or input.key_down("Right"): dir.x += 1.0
        if input.key_down("A") or input.key_down("Left"):  dir.x -= 1.0
        if input.key_down("W") or input.key_down("Up"):    dir.y += 1.0
        if input.key_down("S") or input.key_down("Down"):  dir.y -= 1.0
        if autoplay():
            dir = self.target - world.get(e, Transform).position
        var tr := world.get(e, Transform)
        tr.position += dir.normalized() * SPEED * dt
        world.set(e, tr)
```

```python
# scripts/main.buke
import player, coin                 # same module: shared heap, direct calls
from engine import log

var score := 0
var round := 1
var coins: List[Entity] = []

func init():
    log.info("coin dash started")
    coin.spawn_batch(coins, 5)

func frame(dt: float):
    for c in coins.copy():
        if coin.touches_player(c):
            coins.remove(c)
            score += 1
    if coins.is_empty():
        round += 1
        coin.spawn_batch(coins, 5 + round * 3)
```

### 9.2 Mod yolu (coin_dash_mods gibi)

Her mod ayrı, sandbox'lı bir modüldür. `mod.toml` bugünkü gibi kalır, yalnızca bir `[build] entry` satırı eklenir; hangi yetkinin verileceğine oyunun politikası karar verir. Modlar yalnızca `@provide` fonksiyonları ve `@event` tipleri üzerinden konuşur. Modlar arasında geçen değerler yalnızca copy tiplerdir (int, float, bool, Entity, str, bytes, Vec2 gibi struct'lar), çünkü bir modun heap handle'ı başka bir modda anlamsızdır.

```toml
# mods/dash_core/mod.toml (only [build] is new)
[mod]
id = "dash_core"
version = "1.0.0"
[build]
entry = "src/main.buke"
[permissions]
namespaces = ["engine.world", "engine.input", "engine.log", "engine.time", "engine.events", "game"]
```

```python
# mods/dash_core/src/main.buke: owns the player, the score and the rounds
from engine import world, events, Transform
import player                        # player.buke in the same mod = same module

@event                               # other mods can read it
class RoundStarted:
    number: i32
    coins: i32

var score := 0
var round := 0
var needed := 0

@provide
func player_x() -> f32:
    """The x position of the player, in world units."""
    return world.get(player.entity, Transform).position.x

@provide
func player_y() -> f32:
    """The y position of the player, in world units."""
    return world.get(player.entity, Transform).position.y

@provide
func pickup(value: int):
    """A coin was collected; starts the next round when enough are in."""
    score += value
    if score >= needed:
        start_round(round + 1)

func start_round(r: int):
    round = r
    needed += 5 + r * 3
    events.send(RoundStarted(number = r, coins = 5 + r * 3))

func init():
    player.spawn()
    start_round(1)
```

```python
# mods/dash_coins/src/main.buke: a different author's mod
from engine import world, events, random, Transform, Sprite
from game import texture
from dash_core import player_x, player_y, pickup, RoundStarted   # needs [dependencies] dash_core = "^1"

var coins: List[Entity] = []          # lives in dash_coins' own heap

func frame(dt: float):
    for ev in events.read(RoundStarted):
        for i in 0..ev.coins:
            var e := world.spawn()
            world.insert(e, Transform(position = Vec2(random.f32() * 300.0, random.f32() * 200.0)))
            world.insert(e, Sprite(texture("coin_sheet.png"), size = Vec2(12.0, 12.0)))
            coins.push(e)
    var p := Vec2(player_x(), player_y())   # two calls into dash_core
    for c in coins.copy():
        if (world.get(c, Transform).position - p).length() < 10.0:
            world.despawn(c)
            coins.remove(c)
            pickup(1)
```

Bu B2 listesi yalnızca skaler döndürür, bu yüzden konum iki fonksiyondur; B3'ten beri `@provide` struct ya da vektör de döndürebilir (`player_pos() -> Vec2`).

### 9.3 Farklar

| Yön | Script | Mod |
|---|---|---|
| Güven | Güvenilir, tüm namespace'ler, dosya okuma | Sandbox'lı, yalnızca verilen namespace'ler, kendi paket varlıkları, kotalar |
| Dosyalar | Tüm dosyalar tek modül | Mod başına bir modül; kendi dosyaları aynı heap'i paylaşır |
| Parçalar arası çağrı | Doğrudan çağrı, her tür (List, nesneler) | Yalnızca copy tipli `@provide` |
| Olaylar | Düz motor olayları | Diğer modların okuduğu `@event` tipleri |
| Yükleme / yeniden yükleme | `engine.load` / `watch_source` | Mod yükleyici, `[dependencies]` sürüm kontrolü, unload temizliği |
| Web | Gömülü veya oyun tarafından çekilir | derlemenin `mods/*.efmod` dosyaları veya oyuncunun içe aktardıkları |

Tablodan sonra üç kural geçerlidir:

1. **Çağrı sırasında geri çağrı yok:** dash_coins `dash_core.pickup()` içindeyken dash_core, dash_coins'e geri çağrı yapamaz (bu `Busy` olur). Bu yüzden turlar, dash_coins'in bir sonraki karede okuduğu bir olayla duyurulur; .efa sürümü de bunu zaten böyle yapar.
2. **Heap nesneleri modlar arasında geçemez:** `coins: List[Entity]` yalnızca dash_coins içinde yaşar. dash_core coin listesini isteseydi, copy değerler döndüren bir `@provide` ya da bir struct gerekirdi.
3. **Bugünkü .efa'ya göre:** elle buffer doldurma yok (`resb Transform.size`, `i32.store ... Sprite.layer`); kopyalamayı `world.get` / `world.set` yapar.
