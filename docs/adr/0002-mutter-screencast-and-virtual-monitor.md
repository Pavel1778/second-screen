# ADR 0002: Mutter ScreenCast, виртуальный монитор и порядок подключения

Статус: принято (этап 0), реализация — этап 2. Дата: 2026-12-24.

## Контекст

Хост должен создать виртуальный монитор через приватный D-Bus API
`org.gnome.Mutter.ScreenCast` и получить поток через PipeWire. API приватный:
в XML прямо написано «No compatibility between versions are promised».

Задание утверждает: «На Mutter 48 монитор появляется после согласования формата
PipeWire. Подключай потребителя до ожидания монитора». Это нужно было проверить
по исходникам, а не принимать на веру.

## Что установлено по исходникам

Источник: GNOME/mutter, ветка `main` (mutter 51.1) и тег `48.0`.

1. D-Bus интерфейс (`data/dbus-interfaces/org.gnome.Mutter.ScreenCast.xml`):
   - `ScreenCast.CreateSession(a{sv}) -> o`, свойство `Version` (i);
   - `Session.RecordVirtual(a{sv}) -> o`, `Session.Start()`, `Session.Stop()`,
     сигнал `Closed`;
   - `Stream.Start()`, `Stream.Stop()`, свойство `Parameters`;
   - сигналы `PipeWireStreamAdded(u)` и (с API 5) `PipeWireStreamAddedV2(a{sv})`
     с `node-id` и `node-serial`.
2. `META_SCREEN_CAST_API_VERSION` = **4** в теге 48.0 и 5 в `main`. Значит на
   Debian 13 (GNOME 48) доступен только `PipeWireStreamAdded(u)`; `V2` надо
   включать по `Version` >= 5, а не безусловно.
3. `RecordVirtual` в 48.0 (`src/backends/meta-screen-cast-session.c`,
   `handle_record_virtual`) читает **только** `cursor-mode` и `is-platform`.
   Свойства `modes` (список режимов, фиксирующий размер) в 48 нет — оно описано
   в XML ветки `main`. Следствие: **на GNOME 48 размер виртуального монитора
   задаёт согласованный формат PipeWire**, а не D-Bus.
4. Монитор создаётся при обновлении параметров потока:
   `meta_screen_cast_virtual_stream_src_notify_params_updated` →
   `ensure_virtual_monitor(video_format)`
   (`src/backends/meta-screen-cast-virtual-stream-src.c`, 48.0). Размер и
   частота монитора берутся из согласованного формата (`create_mode_info`:
   `video_format->size`, `max_framerate`). До согласования монитора нет —
   утверждение задания верно.
5. Что предлагает Mutter (`build_format_params`,
   `src/backends/meta-screen-cast-stream-src.c`, 48.0): размеры
   `1x1 .. 16384x16386`, по умолчанию `1280x720`; кадровая частота
   `1/1 .. 1000/1`, по умолчанию `60/1`; форматы BGRx/BGRA и другие.
   То есть 1920×1080@60 достижимо, но **заказывать его должен потребитель**,
   иначе получим 720p.
6. Узел PipeWire создаётся в обычном демоне пользователя:
   `pw_context_connect(priv->pipewire_context, NULL, 0)`
   (`src/backends/meta-screen-cast-stream-src.c`, 48.0). Отдельного метода
   «дай fd» в интерфейсе ScreenCast нет (в отличие от portal). Потребитель
   подключается к дефолтному сокету и использует `node_id` из сигнала.
7. Монитор уничтожается при `dispose` источника
   (`meta_screen_cast_virtual_stream_src_dispose` →
   `g_clear_object(&virtual_src->virtual_monitor)`), то есть при остановке
   потока или сеанса.

## Решение

1. Приватный API изолируется за trait (`VirtualMonitor` с методами
   `create/start/stop/parameters`), реализация на `zbus`. В тестах — фиктивная
   реализация, без D-Bus.
2. Порядок: `CreateSession` → `RecordVirtual` → подписка на
   `PipeWireStreamAdded` **до** `Stream.Start()` → `Session.Start()` →
   подключение потребителя PipeWire с жёсткими caps
   (`video/x-raw,format=BGRx,width=1920,height=1080,framerate=60/1`) →
   ожидание появления монитора (через `org.gnome.Mutter.DisplayConfig`
   `GetCurrentState`) с тайм-аутом. Монитор появляется как следствие
   согласования, а не причина.
3. Версия API читается один раз при handshake: `Version` >= 5 → используем
   `PipeWireStreamAddedV2` (есть `node-serial`), иначе V1. Неизвестная версия
   ниже 3 → понятная ошибка, без попыток «на удачу».
4. Свойство `modes` не передаём (его нет в 48); если когда-нибудь понадобится
   фиксированный размер на новых Mutter — это отдельный путь, включаемый по
   версии API.
5. Остановка: `Session.Stop()`, отключение потребителя, ожидание `Closed`,
   проверка через `DisplayConfig`, что монитора нет. Тайм-аут на каждый шаг.
   Идемпотентность — требование ТЗ.

## Открытые вопросы (этап 2)

- Действительно ли Mutter принимает 1920×1080@60 из caps потребителя и создаёт
  монитор именно такого размера (NEEDS_HARDWARE).
- Что происходит с окнами, которые были на виртуальном мониторе, после его
  удаления (ожидание: GNOME переносит их на основной; проверить на железе).
- Не остаётся ли запись в `~/.config/monitors.xml` после удаления (проверить).
