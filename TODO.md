# TODO — Kernel Space Program

**Цель: настоящая игра.** Главное меню → кнопки работают → VAB → собираешь ракету → запуск → полёт → орбита. Сцены загружаются из оригинальных файлов KSP; до игрового цикла и физики вертикальный срез ещё не доведён.

DLSS, RT/PT, моды — **после** вертикального среза. Сюда не добавлять.

Каждый пункт закрывается только после `cargo check --workspace`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`.

---

## Что сделано

### Интерпретатор (rustydotnet)

- [x] Сцены грузятся из оригинальных `Assets/_Scenes/*.unity`
- [x] `newobj` для external типов (Handle вместо ошибки)
- [x] `Handle` имеет поля — field access на external объектах
- [x] `ldlen`/`stelem` на null-массиве → empty-семантика
- [x] `ldfld` на null/dangling ref → default(тип поля)
- [x] `callvirt` на null external → no-op, на null internal → NRE
- [x] `call`/`invoke` на метод без IL-тела → no-op / default
- [x] `.cctor` запускается перед первым доступом к статикам
- [x] `conv` на `Ref` → адрес
- [x] opcodes `Ldtoken`, `Isinst`, `Castclass`, `Box`, `Unbox`, `Dup`, `Pop`
- [x] `MemberRef`-поля резолвятся в Field rid по имени (base-class fields)
- [x] **`write_instance_field`** — фатальный баг: `match obj` паттерн `v` затенял значение; каждый Stfld писал объект сам в своё поле
- [x] `newarr` — zero-инициализация по типу элемента (struct arrays → ValueType, не I4(0))
- [x] `Ldflda` материализует ValueType в Null-слоте (struct-поля объекта)
- [x] opcodes `Stobj`, `Ldobj`, `Cpobj` (структуры через указатель)
- [x] `RuntimeHelpers::InitializeArray` — копирует RVA-данные из PE в managed-массив
- [x] **SEH: try/catch/leave/endfinally** — EH-секции декодируются, catch dispatch работает, leave/endfinally для finally
- [x] `TypeSpec` резолв для generic полей и методов (`List<T>.field`, `TMP_ListPool<T>.Get`)
- [x] `TypeSig::Var/MVar` в `type_sig_display_name` — TypeSpec blob'ы с generic-параметрами парсятся
- [x] `Event::Trace` получил `stack_top` (значение верха стека после инструкции)
- [x] `Frame` получил `method_rid` и `pending_leave` (для SEH и диагностики)

### Icalls (rustydotnet)

- [x] `LayerMask::NameToLayer`, `CultureInfo::CreateSpecificCulture/get_Name`
- [x] `Array::get_Length`, `Object::GetHashCode/GetType`
- [x] `Type::GetTypeFromHandle/get_FullName`
- [x] `String::Format/Join/Substring/Replace/Trim/ToCharArray/Equals/Split/Contains/StartsWith/EndsWith`
- [x] `Activator::CreateInstance`, `Path::Combine`, `File::Exists/ReadAllText`
- [x] `PlayerPrefs` (Get/Set/HasKey/Save)
- [x] `Input::GetJoystickNames/get_mousePresent/get_anyKey`
- [x] `Application::get_isPlaying/platform/dataPath/persistentDataPath/streamingAssetsPath/version/productName`
- [x] `Camera` set_*/get_* (ortho, fov, clip, depth, bg, flags, culling, rect, aspect, targetTexture)
- [x] `Behaviour/GameObject/Component` set_enabled/get_enabled/get_activeSelf/SetActive
- [x] `RectTransform` set_*/get_* (sizeDelta, anchoredPosition, anchorMin/Max, pivot, offsetMin/Max, rect)
- [x] `Delegate::Combine/get_Target`, `SceneManager::add/remove_sceneLoaded`
- [x] `EventData<T>::Add/Remove`
- [x] `Shader::Find/PropertyToID`
- [x] `GetComponent`/`GetComponentInParent`/`GetComponentInChildren` (single + array variants)
- [x] LINQ: `Where/Select/ToList/ToArray/OrderBy/Cast/Any/Contains/Count/Sum/FirstOrDefault/First/SingleOrDefault/Single`
- [x] `IEnumerable<T>.GetEnumerator`, `ICollection<T>.get_Count`, `IList<T>.get_Item/get_Count`
- [x] `Thread::get/set_CurrentCulture/CurrentUICulture/get_CurrentThread`
- [x] `RenderTexture::Create`, `Texture/.ctor`, `Texture2D/.ctor`

### Диагностика и документы

- [x] `SCENES.md` — иерархия всех сцен KSP и нужные GameObject
- [x] `AWAKE_ERRORS.md` — детальный разбор всех оставшихся Awake-ошибок
- [x] Тесты: `dump_tmp_awake`, `dump_tmp_onenable`, `dump_loading_screen_awake`, `loading_screen_awake_runs_through_interpreter`
- [x] NRE-ошибки включают имя метода (`current_method_name`)

### Состояние тестов

- На текущем дереве 2026-12-22: `cargo fmt --all -- --check`, `cargo check --workspace` и `cargo clippy --workspace -- -D warnings` прошли.
- `cargo test --workspace` прошёл: все тесты успешны, один исследовательский тест ignored; локальные asset-backed проверки также прошли. В integration-test wrappers остаются предупреждения `dead_code` (Credits и Tracking Station), не блокирующие тесты.

---

## Текущее состояние (честно, 2026-12-22)

- Главное меню рендерится из оригинальной `kspMainMenu.unity`; окружение и 3D TMP-подписи восстановлены, но визуально остаются дефекты: повторяющиеся планеты/подписи и неполная верстка.
- Loading scene показывается первой до PNG-кеширования; проверено по порядку `First frame: Loading` → `Discovering PNG files` → cache progress. UI остаётся отзывчивым во время кеша.
- Loading UI использует 4 serialized loading states, исходные изображения и TMP-компоненты. Заставки занимают viewport с сохранением пропорций и кадрированием под широкое окно; PNG recovery сохраняют исходное разрешение (обычно 1920×1080).
- Progress bar получает долю завершённых PNG, динамическая подпись размещается внутри полосы. Полная визуальная приёмка loading screen остаётся открытой.
- Нажатие `Start Game` переключает стадию меню, но пользователь сообщил, что кнопки не работают. В старом логе повторные клики порождали параллельные загрузки Settings/Credits; добавлена блокировка навигации до завершения загрузки. Новый подтверждающий запуск после этой правки ещё не зафиксирован. Loader-backed Settings test подтверждает: prefab expansion уже выполняется существующим `SceneAssets::try_collect`, раскрывает 166 документов и 53 MonoBehaviour; среди 19 разрешённых скриптов есть `KSP.UI.Screens.Settings.SettingsScreen` (а не предполагаемый ранее `SettingsSetup`). Из неподдержанных сериализованных форм найден только `UICanvasPrefabSpawner.prefabs` (массив); nested-struct ошибки в этой сцене не найдены. Тест дополнительно вызывает `SettingsScreen.Awake` и подтверждает, что `setupPrefab` и `setup` остаются null после binding. Декомпиляция той же локальной `Assembly-CSharp.dll` показывает: Awake копирует `setupPrefab.setup`, а Start сначала входит в `Setup()` и лишь потом вызывает `LoadSelectables()`/`StartCoroutine`. Следовательно, первый блокер — незаполненная ссылка `setupPrefab`, не coroutine. Локальный оригинальный `Assets/GameObject/SettingsSetup.prefab` содержит сериализованные `SettingsSetup.tabs` и GUID-ссылки на внешние оконные prefabs, но prefab с нужным `SettingsScreenSetup` скриптом пока не найден в локальном exported Assets tree. Сначала проследить реальную ссылку из раскрытого SettingsCanvasOptional prefab и определить, отсутствует ли исходный asset в export или не загружается. Не придумывать замену/clone. Позже Start использует типизированные `UnityEngine.Object.Instantiate` для SettingsScreenTab/SettingsTemplate/SettingsWindow; поддержка должна быть scene-aware. Полный production loader прогон и визуальная приёмка Settings остаются открытыми. VAB и запуск недоступны.
- Полный `cargo test --workspace` после исправления loading UI assertion и scene lifecycle eligibility прошёл без падений. Initial lifecycle теперь вызывает `Awake` для активной иерархии (включая disabled Behaviour), а `OnEnable`/`Start` — только для активной иерархии и включённого Behaviour; динамическое расписание enable/disable ещё не реализовано.

---

## Этап 1. Довести интерпретатор до «Awake/OnEnable/Start без исключений»

Историческая отметка ниже описывает предыдущий этап интерпретатора. Текущая
проверка пользовательского UI и полный свежий подсчёт исключений ещё не
завершены; не использовать эту формулировку как доказательство готовности.

Добавлены внешние-stub'ы:
- Icalls: `GraphicRegistry.RegisterGraphicForCanvas`, `CanvasUpdateRegistry`, `Graphic`(`Set*Dirty`/`get_canvas`/`get_canvasRenderer`/`material`), `MaskableGraphic`(`RecalculateClipping`/`RecalculateMasking`/`material`)
- Static-fallback для external-полей: `Ldsfld` на MemberRef класса материализует Handle
- Synthetic field-rid для внешних типов (`UnityEngine.UI.MaskableGraphic`)

### 1.A GameSettings — `Single::TryParse`

- [x] Добавлены icall `System.Single::TryParse` и `System.Int32::TryParse` с записью результата в byref.
- [ ] Проверить `GameSettings.Awake` в запуске клиента; свежего лога с результатом нет.

### 1.B TMP `OnEnable`

- [x] Добавлена выборочная трассировка `TMPro.TextMeshProUGUI.OnEnable` через `DUMP_TMP_ONENABLE=1` и диагностический тест `dump_tmp_onenable`.
- [ ] Установить причину `expected object ref, got I4(0)` на сериализованных объектах живой сцены и проверить все четыре вызова. Свежего trace-лога нет.

### 1.C LoadingScreen — пустые сериализованные ссылки

- [x] `ksploading.unity` bind-тест проверяет dispatch реального `Awake`; отдельный тест подтверждает NRE для пустого экземпляра и успешный `Awake` после инъекции ссылок-компонентов.
- [ ] В живой сцене host пока не связывает отсутствующие `tipsText`/`scrollBar` и остальные ссылки; запуск с чистым `LoadingScreen.Awake` не подтверждён.

### 1.D Финальная проверка

- [ ] Свежий запуск клиента: проверить все `threw` и порядок `Awake` → `OnEnable` → `Start`.
- [ ] Подтвердить появление текстов TMP на фактическом экране меню.

---

## Этап 2. UI появляется само (не руками)

После того как скрипты отрабатывают без исключений:

- [ ] **2.1** `MainMenuEnvLogic.Start` включает правильную зону меню (удалить ручной `select_menu_environment`)
- [ ] **2.2** `TextProButton3D.Start` задаёт текст кнопок (TextMeshPro получает строки из скрипта)
- [ ] **2.3** `UIMasterController.Awake/Start` перепривязывает UI к Canvas (удалить fallback `default_canvas`)
- [ ] **2.4** Проверить игровые кнопки после перехода на штатные Canvas/UnityEvent callbacks; `Start Game` сейчас меняет только стадию меню
- [ ] **2.5** Загрузочный экран: `LoadingScreen` скрипт задаёт текст/картинки (не чёрный экран)

---

## Этап 3. Игра: от меню до орбиты

- [ ] **3.1** `ksp_client → ksp_core` зависимость, physics tick в цикле
- [ ] **3.2** Сцена KSC: здания, кнопки перехода
- [ ] **3.3** VAB: список деталей из `.cfg`, крепление, масса/TWR
- [ ] **3.4** Запуск: тяга, гравитация, staging, SAS
- [ ] **3.5** Вертикальный срез: Kerbal X → орбита (скринкаст)
- [ ] **3.6** Орбитальная карта: траектория, манёвры

---

## Этап 4. Рендер для игры (минимум)

### Визуальная приёмка — не закрыта

- [ ] Убрать двойной Кербин: проверить пересечение масок активных камер и выбор окружения.
- [ ] Не рисовать 3D TMP-кнопки повторно как экранный Canvas; получать подписи из сериализованного TMP/локализации, а не из имён GameObject.
- [ ] Показывать только текущую стадию меню; убрать посторонние подписи и текст за пределами экрана.
- [ ] Восстановить исходный TMP-шрифт/материал и перспективное размещение; исправить направление UV и общую базовую линию глифов.
- [ ] Пользовательский скриншот loading screen: проверить изображение, подписи и обновление полосы; количество UI quads само по себе не является приёмкой.
- [ ] Пользовательский скриншот меню после исправлений: проверить планеты, подписи, шрифт и активную стадию.

- [ ] Скайбокс (сейчас fallback на цвет фона)
- [ ] Освещение: направленный свет, ambient
- [ ] Материалы KSP: diffuse/specular/emissive

---

## Метрики

| Метрика | Сейчас | Цель |
|---|---|---|
| Сцены из оригинальных `.unity` | ✅ все | все |
| Awake без исключений | 66/69 (историческая оценка, до последних изменений) | 69/69 |
| OnEnable без исключений | 65/69 (историческая оценка, до последних изменений) | 69/69 |
| `.cctor` вызывается | ✅ да | да |
| SEH (try/catch) | ✅ да | да |
| Value-типы (Vector2,Rect) | ✅ да | да |
| `newarr` struct-init | ✅ да | да |
| `Stobj`/`Ldobj` | ✅ да | да |
| `InitializeArray` | ✅ да | да |
| TypeSpec generic resolve | ✅ да | да |
| OnEnable/Start вызываются | Awake+OnEnable+Start (историческая оценка; свежий runtime-лог не проверен) | готово |
| Awake+OnEnable+Start без исключений | историческое утверждение `0/138+`, требует повторного запуска | 0 исключений |
| UI текстуры/шрифты загружены | 0 | все |
| Кнопки кликабельны | нет | да |
| Ракета летит | нет | да |
