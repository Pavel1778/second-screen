# ADR 0004: выбор энкодера по пробному кодированию, а не по наличию плагина

Статус: принято (этап 0), реализация — этап 2. Дата: 2026-12-24.

## Контекст

ТЗ требует: «Кодеки: сначала VA-API, запасной `x264enc` (`tune=zerolatency`, без
B-кадров). Выбор по результату пробного запуска, а не по наличию плагина».

Это не перестраховка. В песочнице (Debian 13, GStreamer 1.26.2, пакет
`gstreamer1.0-plugins-bad`) файл `libgstva.so` присутствует, но
`gst-inspect-1.0 vah264enc` отвечает «No such element», а `gst-inspect-1.0 va`
показывает «0 features»: без доступного VA-API устройства (`/dev/dri` в
песочнице нет) плагин не регистрирует элементы. Проверка «плагин есть» даёт
ложноположительный результат.

## Установленные факты (LOCAL, GStreamer 1.26.2 / Debian 13)

- `x264enc` присутствует; свойства: `tune` (флаги, включая `zerolatency`),
  `bframes`, `key-int-max`, `rc-lookahead`, `sliced-threads`, `speed-preset`,
  `bitrate`.
- `pipewiresrc` присутствует; свойства: `path` (id узла), `fd`, `do-timestamp`,
  `resend-last`, `keepalive-time`, `max-buffers`, `min-buffers`, `always-copy`,
  `client-name`. Шаблон пада — `ANY`.
- `h264parse` без явных caps отдал поток, который `ffprobe` не смог разобрать
  как Annex B (ошибки `non-existing PPS`, `missing picture`). С caps
  `video/x-h264,stream-format=byte-stream,alignment=au` поток разбирается
  корректно. **Вывод: caps на выходе парсера обязательны.**
- `x264enc` с входными caps `colorimetry=bt709` пишет VUI: `color_space=bt709`,
  `color_transfer=bt709`, `color_primaries=bt709`, `color_range=tv`,
  `has_b_frames=0`, `refs=1` при `tune=zerolatency` (проверено `ffprobe`
  7.1.6). Требование ТЗ «явно сигнализировать BT.709 и диапазон» выполнимо на
  этом стеке.

## Решение

1. Кандидаты описываются таблицей: `[vah264enc, x264enc]`, каждый с полным
   набором свойств и caps.
2. Перед стартом потока выполняется **пробное кодирование**: короткий pipeline
   с реальными caps 1920×1080@60 и реальным энкодером, N кадров, проверка:
   pipeline дошёл до `PLAYING`, получен хотя бы один буфер, формат потока —
   Annex B. Победитель пишется в лог вместе с причинами отказа остальных.
3. `x264enc`: `tune=zerolatency`, `bframes=0`, `key-int-max` = 2×fps
   (ключевой кадр не реже раза в 2 с), `rc-lookahead=0`, `speed-preset`
   подбирается пробным кодированием по реальному CPU.
4. BT.709 включается на входе энкодера: `videoconvert ! video/x-raw,
   format=I420,colorimetry=bt709`, затем `h264parse ! video/x-h264,
   stream-format=byte-stream,alignment=au`.
5. Битрейт, CPU и задержка в этом ADR не фиксируются: только после измерений на
   этапе 3.

## Открытые вопросы

- Есть ли на хосте рабочий VA-API H.264-энкодер и с какими свойствами
  (`vah264enc` в этой версии GStreamer не исследован: элемента нет в песочнице).
- Хватает ли CPU на программный 1080p60 — измеряется, не предполагается.
