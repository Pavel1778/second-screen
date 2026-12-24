# ADR 0003: декодирование и вывод на Windows (Media Foundation + Direct3D 11)

Статус: принято частично (этап 0), реализация — этап 1. Дата: 2026-12-24.

## Контекст

Клиент должен декодировать H.264 с низкой задержкой, по возможности аппаратно,
и показывать кадр в borderless fullscreen на выбранном мониторе. Целевая машина —
«Windows 10 Lite», то есть неофициальная сборка, в которой Media Foundation или
H.264-декодер могут отсутствовать (как в изданиях N без Media Feature Pack).

## Что установлено по документации Microsoft

Источник: «H.264 Video Decoder», learn.microsoft.com/windows/win32/medfound/h-264-video-decoder
(проверено 2026-12-24).

- Декодер — MFT `CLSID_CMSH264DecoderMFT`, профили Baseline/Main/High до уровня 5.1.
- Вход: `MF_MT_MAJOR_TYPE = MFMediaType_Video` и
  `MF_MT_SUBTYPE = MFVideoFormat_H264`; данные **в Annex B со start codes**:
  «Input data must conform to Annex B of ISO/IEC 14496-10. The data must include
  the start codes. The decoder skips bytes until it finds a valid SPS and PPS».
  Значит конвертация в AVCC (length-prefixed) не нужна, протокол может
  передавать Annex B как есть.
- Выходные подтипы: I420, IYUV, NV12, YUY2, YV12 в системной памяти, либо
  DXGI-поверхности при DXVA.
- Атрибуты: `MF_SA_D3D_AWARE` (только чтение, признак DXVA),
  `CODECAPI_AVLowLatencyMode`, `CODECAPI_AVDecNumWorkerThreads`,
  `CODECAPI_AVDecVideoAcceleration_H264` (аппаратное ускорение можно выключить —
  пригодится для диагностики и для честного «аппаратного декодера нет»).

## Решение

1. Вход декодера — Annex B из `protocol::VideoFrame` без переупаковки.
2. Низкая задержка: `CODECAPI_AVLowLatencyMode = TRUE`; входной тип с
   `MF_MT_FRAME_RATE`, `MF_MT_FRAME_SIZE`,
   `MF_MT_INTERLACE_MODE = MFVideoInterlace_MixedInterlaceOrProgressive`, чтобы
   избежать первого `MF_E_TRANSFORM_STREAM_CHANGE`.
3. Аппаратный путь: `MFCreateDXGIDeviceManager` +
   `MFT_MESSAGE_SET_D3D_MANAGER` на устройстве D3D11 с
   `D3D11_CREATE_DEVICE_VIDEO_SUPPORT`; выход — DXGI-текстуры NV12 без копии
   через CPU.
4. Программный путь (если `MF_SA_D3D_AWARE` == 0 или DXVA не поднялся): выход
   NV12 в системной памяти, загрузка в текстуру, шейдер NV12 → RGB.
5. Шейдер обязан явно преобразовывать BT.709 **limited range** (проверено:
   `x264enc` пишет `color_range=tv`); матрицы из ICC-профиля не применяются.
6. Если H.264-декодер MFT отсутствует вообще — клиент обязан сказать это явно,
   а не показывать чёрный экран. План Б (встроенный софт-декодер, например
   `openh264`) **не выбирается до отчёта probe**: возможно, на машине владельца
   декодер есть.
7. Вывод: borderless fullscreen (`WS_POPUP` на весь монитор, при необходимости
   topmost), flip-model swapchain (`DXGI_SWAP_EFFECT_FLIP_DISCARD`). Exclusive
   fullscreen — отдельный экспериментальный режим: на Windows 10 «настоящий»
   exclusive часто подменяется fullscreen optimizations.
8. Устойчивость: потеря D3D-устройства (`DXGI_ERROR_DEVICE_REMOVED`) и
   отключение монитора не должны ронять клиент — пересоздание swapchain и
   устройства, повторный выбор монитора.

## Открытые вопросы (этап 1)

- Есть ли на целевой машине H.264 MFT и аппаратный DXVA (probe, NEEDS_HARDWARE).
- Реальная задержка пайплайна декодер → swapchain: измеряется на этапе 3,
  сейчас цифр нет.
- Работает ли `CODECAPI_AVLowLatencyMode` у конкретного вендорского декодера.

## Обновление от этапа 1 (2026-12-24)

Отчёты probe изменили две вещи.

1. **`h264_hardware_decoder_count = 0` не значит «только программное
   декодирование».** У машины владельца нет vendor-MFT, но есть
   `Microsoft H264 Video Decoder MFT` с `MF_SA_D3D11_AWARE = yes` и
   `ID3D11VideoDevice` на Radeon R2. Аппаратное декодирование возможно через
   DXVA внутри этого MFT. Прежняя формулировка «software only» была слишком
   сильной и исправлена в самом probe.
2. **Порядок работ.** Этап 1 реализует программный путь (NV12 из системной
   памяти → две текстуры → шейдер BT.709) и откладывает DXGI-вывод: код DXGI
   нельзя проверить в песочнице, а непроверенный путь хуже простого рабочего.
   Решение и его цена зафиксированы в ADR 0006; возврат к DXVA — отдельный
   этап по согласованию.

Из документации Microsoft подтверждено и остаётся в силе: вход декодера —
Annex B со start codes, конвертация в AVCC не нужна; выходные подтипы включают
NV12; `CODECAPI_AVLowLatencyMode` поддерживается с Windows 8.
