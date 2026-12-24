# STATUS — что и как проверено

Легенда:

- `LOCAL` — проверено в песочнице (Debian 13, x86_64, без GPU, без GNOME-сеанса,
  без Windows).
- `CI` — проверено в GitHub Actions.
- `NEEDS_HARDWARE` — может проверить только владелец на своих машинах.
- `PENDING` — ещё не проверено.

Стенд `LOCAL`: Debian 13 (trixie), rustc 1.101.0, GStreamer 1.26.2,
PipeWire 1.4.2, ffprobe 7.1.6, 4 vCPU, без `/dev/dri`, без сессионной D-Bus.

## Этап 0

| Что | Статус | Чем |
| --- | --- | --- |
| Workspace из 4 крейтов собирается | LOCAL | `cargo build --workspace` |
| `cargo fmt --all --check` | LOCAL | проходит |
| `cargo clippy --workspace --all-targets -- -D warnings` | LOCAL | проходит, 0 предупреждений |
| `cargo test --workspace` | LOCAL | 25 тестов, все проходят (21 `protocol` + 4 `probe`) |
| Разбор битых кадров: обрезанные, мусор, чужая длина, превышение лимита | LOCAL | unit-тесты `crates/protocol` |
| `protocol` без платформенных зависимостей | LOCAL | `cargo tree -p protocol -e normal` |
| Windows-код компилируется и проходит clippy | LOCAL | `cargo clippy --target x86_64-pc-windows-gnu -p probe` (типы и линты, без линковки) |
| CI на Linux: fmt, clippy, тесты, probe, тесты скрипта, страж зависимостей, кросс-проверка Windows | CI | run 51622451980, job `linux / debian trixie`, зелёный |
| MSVC-сборка, статический CRT, `.exe` в артефакте | CI | run 51622451980, job `windows / msvc static crt`: «no dynamic CRT imports found», артефакт `second-screen-probe-windows-x86_64` |
| Одинаковые переводы строк на всех ОС (`cargo fmt` на Windows) | CI | первый прогон падал на CRLF; добавлен `.gitattributes` (`* text=auto eol=lf`), повторный прогон зелёный |
| probe работает на реальной Windows | CI | на раннере Windows Server 2022: `os_build 20348`, `product_type server`, 1 программный H.264 MFT, 0 аппаратных, WARP 11_1 без `ID3D11VideoDevice`, 14 режимов монитора |
| Прогон probe на Linux | LOCAL | отчёт печатается, отсутствие D-Bus/DRM не валит прогон |
| Разбор sysfs в `scripts/probe-linux.sh` | LOCAL | `scripts/probe-linux.test.sh`, 12 проверок |
| Отсутствие личных данных в отчётах | LOCAL | тест скрипта: нет MAC, IPv4, путей домашнего каталога |
| Версия ScreenCast API на GNOME 48 = 4 | LOCAL | исходники тега 48.0 (см. ADR 0002), не живой сеанс |
| `x264enc` пишет VUI BT.709 / `color_range=tv` / без B-кадров | LOCAL | кодирование 60 кадров + `ffprobe` |
| `h264parse` требует явных caps `byte-stream,alignment=au` | LOCAL | без caps поток не разбирается `ffprobe` |
| `vah264enc` может отсутствовать при наличии `libgstva.so` | LOCAL | `gst-inspect-1.0 va` → «0 features» без `/dev/dri` |
| Наличие VA-API энкодера на хосте | NEEDS_HARDWARE | отчёт `probe-linux.sh` |
| Версия ScreenCast API на живом GNOME 48 | NEEDS_HARDWARE | `gdbus ... Version`, ожидаем `(<4>,)` |
| 1080p60 из виртуального монитора Mutter | NEEDS_HARDWARE | этап 2 |
| H.264-декодер и DXVA на Windows | NEEDS_HARDWARE | отчёт `second-screen-probe.exe` |
| 1920×1080@60 на мониторе Harper | NEEDS_HARDWARE | отчёт probe (раздел `displays`) |

Замечание про строку «probe работает на реальной Windows»: это раннер GitHub
Actions (Windows Server 2022 без GPU), а не машина владельца. Он доказывает, что
код работает на настоящем Windows API, но не заменяет отчёт с Windows 10 Lite.

## Этап 1 (клиент без сети)

| Что | Статус | Чем |
| --- | --- | --- |
| Разбор Annex B на access units | LOCAL | 19 unit-тестов + 4 теста на реальном потоке x264: «склейка AU = исходный файл байт в байт» |
| Цвет: BT.709 limited → RGB | LOCAL | тесты: чёрный (16) = 0, белый (235) = 1, серый по центру, три основных цвета BT.709 |
| Хранение выбора монитора | LOCAL | тесты roundtrip, устойчивость к мусору, отсутствующий файл |
| Разбор файла реальным бинарником | CI | run 51630131487: `second-screen-client.exe --probe-file` → «30 access units, 2 keyframes» на настоящем Windows |
| Сборка клиента MSVC, статический CRT | CI | run 51630131487, артефакт `second-screen-client-windows-x86_64` (350 КБ), проверка отсутствия `VCRUNTIME140.dll`/`MSVCP140.dll` |
| Тестовые клипы 1080p30 / 720p60 / 1080p60 | LOCAL + CI | `scripts/make-test-video.sh`; `ffprobe`: 300/600/300 кадров, BT.709, `has_b_frames=0`; артефакт `test-videos-h264` (1.9 МБ) из run 51630131487 |
| Картинка, цвет, оба полноэкранных режима, хоткеи | NEEDS_HARDWARE | `docs/STAGE-1-CHECKS.md` |
| Аппаратное декодирование (DXVA) | PENDING | отложено осознанно, см. ADR 0006; решение за владельцем |
| Нагрузка CPU на 1080p60 | NEEDS_HARDWARE | `--stats`, цифры присылает владелец |

## Чего в этом этапе нет

- Захвата экрана, PipeWire, GStreamer-пайплайна (этап 2).
- Сети, TLS, сопряжения (этап 3).
- DXVA-вывода и отдельного потока декодирования.
- Любых цифр задержки и FPS на реальном железе: измерения присылает владелец.

## Как обновляется

После каждого этапа таблица дополняется строками с фактическим доказательством
(команда, вывод, ссылка на прогон CI). Строка не может стать `LOCAL`/`CI` без
воспроизводимой команды.
