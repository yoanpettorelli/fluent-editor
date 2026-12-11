# Sample project

A tiny demo Fluent project for trying Fluent Editor:

- `locales/en-US/` — the source catalogs (`app.ftl`, `browser/menu.ftl`)
- `locales/fr/` — partial French translations; `welcome-user` is
  deliberately **invalid** (it uses `{ $name }` instead of
  `{ $userName }`) so you can see validation catch it
- `locales/de/` — German translations; `browser/menu.ftl` is missing
  entirely so you can see missing-file handling
- `.fluent-editor/project.meta` — remembers `en-US` as the source
  locale, so the sample opens straight into the editor (delete it to
  see the first-open source picker)

Open it with:

```sh
cargo run -- sample-project
```

or pick the `sample-project` folder via **Open project…** in the app.
Feel free to edit away — everything is local and nothing is committed
unless you save.
