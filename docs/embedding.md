# Встраивание Castilia

Castilia встраивается так же, как Android `WebView` или `GeckoView`: приложение создаёт
**View** (один браузинг-контекст), отдаёт ему сеть, шрифты и делегата, кормит событиями ввода и
забирает кадры. Движок `no_std`, без зависимостей; всё, что зависит от ОС, — тонкий слой у хоста.

```
            ┌──────────────── хост (окно, ОС) ─────────────────┐
 события →  │ InputEvent ──► View ──► Frame ──► Compositor      │ → пиксели / GPU / терминал
            │                 │  ▲                  │          │
            │      Delegate ◄─┘  └── Fetcher,       └► Surface │
            │  (навигация,         FontMetrics +      (окно,   │
            │   курсор, диалоги,   GlyphSource        буфер,   │
            │   буфер обмена)                         PNG)     │
            └──────────────────────────────────────────────────┘
```

## Минимальный хост

```rust
use castilia::embed::{View, InputEvent, Offscreen, DefaultDelegate};
use castilia::raster::Pixmap;

let mut view = View::new(my_fetcher, my_fonts, Box::new(DefaultDelegate), 1280.0, 800.0);
view.load_url("https://example.com/");
loop {
    for ev in window.events() { view.handle(ev); }   // мышь, клавиши, колесо, текст
    if view.tick(16.0) {                              // таймеры, rAF, каретка
        let mut out = Offscreen(Pixmap::new(1280, 800));
        view.paint(&mut out);                         // свой растеризатор
        window.blit(&out.0.to_bgrx());
    }
}
```

Полный пример — `examples/browser.rs`: окно X11 (Xlib) и Win32 (GDI), панель адреса
сделана второй `View` на HTML (как chrome-интерфейс Firefox). `browser --shot URL out.png` —
то же самое без окна.

## Что даёт хост

| Трейт | Назначение |
|---|---|
| `network::Fetcher` | HTTP(S), `file:`, редиректы, разрешение URL |
| `layout::FontMetrics` | ширины текста, метрики строки, веб-шрифты |
| `raster::GlyphSource` | шейпинг (глифы и позиции) и контуры глифов для растеризатора |
| `embed::Delegate` | навигация (разрешить/запретить, новое окно), заголовок, URL, курсор, `alert/confirm/prompt`, буфер обмена, загрузка |
| `embed::Surface` *или* `embed::Compositor` | куда выводить кадр |

## Вывод: Surface и Compositor

`View::paint(&mut dyn Surface)` рисует кадр встроенным программным растеризатором
(`src/raster`: AA-пути, рамки, скругления, тени с размытием, градиенты, клипы, трансформации,
PNG/GIF, SVG, текст по контурам глифов) в `Pixmap` (premultiplied ARGB). Окно, offscreen-буфер,
PNG-скриншот — всё это `Surface`.

`View::paint_with(&mut dyn Compositor)` отдаёт сырой `Frame`: display list страницы в
координатах страницы, позицию прокрутки и оверлей (каретка, выделение, полосы прокрутки).
Свой компоновщик может рисовать его через GPU, отправлять по сети или выводить в терминал
(kitty graphics: `Pixmap::to_rgba8()` → base64-чанки; или GPU-сабповерхность Iskra).
Движок про это знать не обязан — слой вывода подключаемый.

## Ввод и интерактив

`InputEvent`: `MouseMove/Down/Up/Leave`, `Wheel`, `KeyDown/KeyUp` (DOM-значения `key`),
`Text` (набранный текст, IME, вставка), `Focus`. View сам делает то, что делает браузер:

- hit-test, `pointer*/mouse*` события в правильном порядке, `mouseover/enter/out/leave`,
  `click` на общем предке нажатия и отпускания, `dblclick`-счёт, `auxclick`, `contextmenu`;
- `:hover`, `:active`, `:focus`, `:focus-visible`, `:focus-within`, `:target` (перерасчёт стилей);
- фокус по клику и по Tab, ввод в `input/textarea/contenteditable`, Backspace, Enter
  (отправка формы), пробел на кнопках и чекбоксах;
- ссылки и формы → `Delegate::navigation_requested`; `target=_blank` и средняя кнопка →
  `Target::NewWindow`; переходы по `#якорю` без перезагрузки; история `back/forward`;
- прокрутка колесом и клавишами (стрелки, PageUp/Down, Home/End, пробел) вьюпорта и
  `overflow: auto/scroll` контейнеров (сначала внутренний), события `scroll`,
  `scrollTo/scrollBy/scrollTop/scrollLeft/scrollIntoView` из JS, `position: sticky` и `fixed`;
- выделение текста мышью (двойной клик — слово, тройной — строка, Shift-клик), Ctrl+A,
  Ctrl+C/Ctrl+V через делегата;
- курсор (`cursor` из CSS, указатель над ссылками, I-beam над текстом и полями).

## Порт на свою ОС

Нужно четыре вещи: `Fetcher` (сокеты + TLS), шрифты (`FontMetrics` + `GlyphSource`; пример
на ttf-parser в `examples/common/font.rs`), окно, куда копировать `Pixmap`, и цикл событий,
который переводит ввод в `InputEvent`. Для JIT — ещё `platform::CodeMemory`. Никаких
зависимостей от libc, потоков или GPU у движка нет.
