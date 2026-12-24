# AGENTS.md — правила работы в репозитории second-screen

Память проекта для людей и агентов. Читать перед любой задачей.

## Что это за проект

Второй экран: ноутбук на Debian 13 (GNOME 48, Wayland) создаёт виртуальный монитор,
захватывает его, кодирует в H.264 и отдаёт по TCP+TLS клиенту на Windows 10,
который показывает картинку на внешнем мониторе (Harper) в borderless fullscreen.

Приоритеты по убыванию: стабильность → задержка → читаемость текста → простота → вид.

## Железные правила

1. **Никаких заявлений «работает» без проверки.** Каждому результату — статус:
   - `LOCAL` — проверено в песочнице (Debian 13, без GPU, без GNOME-сеанса);
   - `CI` — проверено в GitHub Actions;
   - `NEEDS_HARDWARE` — может проверить только владелец проекта; нужны точные
     команды, ожидаемый результат и список логов.
2. **Не выдумывать API, версии крейтов, флаги.** Сверяться с исходниками и
   документацией; в `docs/` указывать, откуда взято (файл/строка/URL).
3. **Цифры задержки, CPU, памяти и размера потока** — только из измерения, с
   указанием стенда и методики. Никаких «примерно 16 мс».
4. **Один этап — одна ветка — один PR.** После этапа остановка и ожидание
   отчёта владельца. Следующий этап не начинать.
5. **`unwrap`/`expect` запрещены** в сетевом коде и при очистке ресурсов; в тестах
   разрешены через `#[allow(clippy::unwrap_used, clippy::expect_used)]`.
   Каждый `unsafe` — с комментарием `// Safety: ...` (линт `undocumented_unsafe_blocks`).
6. **Секреты не попадают в репозиторий и логи.** Токен сопряжения и ключи не
   печатаются; `Debug` для структур с токеном пишется вручную и редактирует поле.

## Команды

```bash
rustup show                      # поставит toolchain из rust-toolchain.toml
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p probe
./target/release/second-screen-probe --report-file target/probe-report.txt

# локальная проверка Windows-кода без Windows (типы и линты, без линковки):
rustup target add x86_64-pc-windows-gnu
cargo clippy -p probe -p client-windows --target x86_64-pc-windows-gnu -- -D warnings

# проверка разбора sysfs в скрипте диагностики:
./scripts/probe-linux.test.sh

# клиент (lib-часть проверяется и на Linux):
cargo test -p client-windows
cargo clippy -p client-windows --target x86_64-pc-windows-gnu -- -D warnings

# тестовые клипы для проверки на Windows:
./scripts/make-test-video.sh --width 1920 --height 1080 --fps 30 --seconds 10 \
    --out test-1080p30.h264
```

Toolchain зафиксирован в `rust-toolchain.toml` (1.101.0), `Cargo.lock` в git.
Windows-клиент собирается со статическим CRT (`.cargo/config.toml`).

## Структура

| Крейт | Назначение | Платформа |
| --- | --- | --- |
| `protocol` | кадрирование, сообщения, версии | без платформенных зависимостей |
| `host-linux` | Mutter ScreenCast → PipeWire → GStreamer → H.264 | Linux |
| `client-windows` | Media Foundation → D3D11 (`lib`: Annex B, цвет, конфиг — тестируются везде) | Windows |
| `probe` | диагностика обеих машин | Linux + Windows |

Правило: `protocol` не имеет права зависеть от `windows`, `zbus`, `tokio`,
GStreamer. Это проверяется в CI шагом `protocol stays platform independent`.

## Решения

- `docs/adr/` — почему сделано так. Новый значимый выбор → новый ADR.
- `docs/STATUS.md` — что и с каким статусом проверено, с указанием стенда.
- `docs/RISKS.md` — риски и места, где задание расходится с фактами.
- `docs/STAGE-0-CHECKS.md` — что должен прогнать владелец на своём железе.

## Проверенные факты, на которые опирается код

- Mutter 48 отдаёт `org.gnome.Mutter.ScreenCast` API **версии 4**:
  `RecordVirtual` понимает только `cursor-mode` и `is-platform`, свойства
  `modes` нет; сигнал `PipeWireStreamAdded` — только V1 (V2 появился в API 5).
  Поэтому размер виртуального монитора задаёт **согласованный формат PipeWire**,
  а не D-Bus.
- Узел PipeWire создаётся в обычном демоне пользователя
  (`pw_context_connect(..., NULL, 0)`), поэтому потребитель подключается к
  дефолтному сокету и использует `node_id` из сигнала.
- `h264parse` без явных caps отдаёт не Annex B; пайплайн обязан фиксировать
  `video/x-h264,stream-format=byte-stream,alignment=au`.
- `x264enc` при `colorimetry=bt709` на входе пишет VUI BT.709, `color_range=tv`,
  `has_b_frames=0` при `tune=zerolatency`.
- Наличие `libgstva.so` не значит наличие `vah264enc`: без `/dev/dri` плагин
  регистрирует 0 элементов. Энкодер выбирается пробным кодированием.
- `h264_hardware_decoder_count = 0` не значит «только софт»: Microsoft MFT с
  `MF_SA_D3D11_AWARE` умеет DXVA. Так и написано в отчёте probe.
- Клиент этапа 1: программный путь, две текстуры (R8 + R8G8), шейдер BT.709
  limited. DXVA отложен осознанно (ADR 0006).

Подробности и ссылки — в ADR 0002, 0003, 0004.

## Стиль

- Код, идентификаторы, коммиты, сообщения CI — английский.
- Документация для владельца (`docs/`) — русский.
- Комментарий в коде только там, где объясняет неочевидное (инвариант,
  требовательность API, порядок вызовов), а не пересказывает код.
