# Источники и границы применения

Alladin — самостоятельный проект для локальной аналитики. Первый этап ограничен автономным CLI на Rust. Ссылки ниже объясняют проектные решения. Они не подтверждают точность прогнозов, готовность мобильной сборки или наличие подключения к брокеру.

## Прогноз и риск

| Первоисточник | Применение в Alladin |
| --- | --- |
| [BlackRock Systematic, Alpha reimagined](https://www.blackrock.com/se/intermediaries/literature/whitepaper/alpha-reimagined-en.pdf) | Проверять отдельные сигналы, их взаимозависимость и вклад в общий прогноз. При сравнении позиций учитывать издержки и корреляции. |
| [BlackRock, Market neutral investing](https://www.blackrock.com/us/financial-professionals/insights/market-neutral-investing) | Различать прогноз движения цены и прогноз относительно индекса. Бумага может отстать от индекса и подорожать. |
| [Aladdin Risk](https://www.blackrock.com/aladdin/platforms/products/aladdin-risk) | Сравнивать риск портфеля до и после изменения позиции. Показывать вклад инструмента, сектора и общих факторов. |
| [BlackRock, Market-Driven Scenarios](https://www.blackrock.com/aladdin/platforms/solutions/aladdin-wealth/making-of-a-market-driven-scenario) | Задать событие, явные и связанные изменения факторов, затем переоценить позиции. Условный убыток при стрессе не задаёт вероятность этого события. |

Публичные материалы BlackRock не раскрывают универсальную формулу выбора Long или Short. Состав модулей, веса сигналов и сравнение с сохранением текущей позиции требуют отдельной проверки.

## Аналоги и воспроизводимость

- [NautilusTrader, Rust](https://nautilustrader.io/docs/latest/concepts/rust/) и [временные метки адаптеров](https://nautilustrader.io/docs/latest/developer_guide/adapters/#historical-market-data-timestamps). Обработчик данных может работать без управления заявками. Время начала свечи и время доступности её итоговых значений различаются.
- [FRED и ALFRED, версии данных](https://fred.stlouisfed.org/docs/api/fred/realtime_period.html). Для повторного расчёта на момент `t` выбирать по каждому наблюдению последнюю редакцию, доступную к `t`. Исправление, полученное позднее, сохранять отдельно. Если дата исходной публикации неизвестна, дату загрузки отмечать как время первого наблюдения приложением.
- [Polars, поиск по времени](https://docs.pola.rs/api/rust/dev/polars/prelude/enum.AsofStrategy.html) и [чтение Parquet](https://docs.polars.io/user-guide/lazy/sources_sinks/). Вариант для массового пересчёта истории после измерений. Поиск назад по дате события сам по себе не исключает поздние исправления.
- [Ponytail, правила разработки](https://github.com/DietrichGebert/ponytail/blob/main/.agents/rules/ponytail.md). Сначала использовать имеющиеся средства. Для новой логики проверять результат и обработку ошибок. Правила не входят в зависимости приложения.

## Finam Trade API

Планируемый мобильный клиент запрашивает только свечи и служебные сведения для авторизации. Остальные методы приведены для различения способов постраничной выборки.

| Метод или документ | Условия запроса |
| --- | --- |
| [Подключение и доступ](https://api.finam.ru/getting-started/chto-delat-kogda-api-otvechaet-ne-tak/podklyuchenie-i-dostup/) | Право «Просмотр» проверяется по `readonly`. Доступ к площадке и задержка котировок проверяются отдельно. |
| [REST, MarketDataService.Bars](https://api.finam.ru/docs/rest/) и [схема запроса](https://github.com/FinamWeb/finam-trade-api/blob/main/proto/grpc/tradeapi/v1/marketdata/marketdata_service.proto) | `GET /v1/instruments/{symbol}/bars` принимает `timeframe`, `interval.start_time` и `interval.end_time`. Начало включено, конец исключён. Для разбиения нужны смежные интервалы UTC. У метода нет параметров `cursor` и `page_size`. |
| [Глубина истории](https://api.finam.ru/getting-started/bystryy-start/poluchit-kotirovku-i-istoriyu/) | M1 — 7 дней, M5/M15/M30/H1/H2/H4/H8 — 30 дней, D — 365 дней, W/MN/QR — 5 лет. Разбиение запроса не расширяет доступную историю. Уточнить значения перед подключением. |
| [Свечи и торговые сессии](https://api.finam.ru/getting-started/chto-delat-kogda-api-otvechaet-ne-tak/svechi-i-torgovye-sessii/) | Метка обозначает начало свечи. Последняя свеча может изменяться. История учитывает дробление и консолидацию акций, дивидендная корректировка не применяется. |
| [REST, AssetsService.AllAssets и NewsService.GetNewsHistory](https://api.finam.ru/docs/rest/) | У `GET /v1/assets/all` следующая страница запрашивается с `cursor` из предыдущего `next_cursor`. У `GET /v1/news/history` сохраняют фильтр и диапазон, передают непрозрачный курсор и исключают повторы по `(id, version)`. Эти правила относятся к справочнику и новостям. |
| [Лимиты и повторы](https://api.finam.ru/getting-started/limity-i-vosstanovlenie/guide-limits/) | Квоты зависят от метода и профиля. При 429 приостановить обращения к методу, учитывать `Retry-After` и срок сброса квоты. |

## Мобильное приложение

- [Rust на Android](https://doc.rust-lang.org/rustc/platform-support/android.html), [требования Tauri 2](https://v2.tauri.app/start/prerequisites/) и [команды сборки](https://v2.tauri.app/reference/cli/). Цель Rust — `aarch64-linux-android`, параметр Tauri — `aarch64`, ABI Android — `arm64-v8a`.
- [Транзакции SQLite](https://www.sqlite.org/transactional.html) и [Android Keystore](https://developer.android.com/privacy-and-security/keystore). Версии данных и результат фиксируются совместно. Ключ шифрования секрета хранится средствами Android.
- [Время запуска Android](https://developer.android.com/topic/performance/issues/launch-time) и [память WebView](https://developer.android.com/topic/performance/memory/guide/webview-memory). Измерять готовность карточки отдельно от первого кадра. PSS основного процесса не включает изолированный процесс отрисовки.

[План реализации и испытаний Android](ANDROID.md)
