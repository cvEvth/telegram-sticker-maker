# 界面翻译

界面文字以简体中文写在代码中（`tr("…")` / `QCoreApplication::translate("…", "…")`），本目录为英语和俄语的 Qt Linguist 翻译文件。构建时 lrelease 将其编译为 `.qm`，嵌入程序资源 `:/i18n`。

## 修改界面文字后

1. 从源码更新 `.ts`（新增文字标为未完成，已删除的文字被移除）：

   ```bat
   cmake --build --preset dev --target update_translations
   ```

2. 用 Qt Linguist（`linguist.exe`）或直接编辑 `.ts`，补全 `type="unfinished"` 的条目。
3. 含 `%n` 的为复数条目：英语填 2 个 `<numerusform>`（单数、复数），俄语填 3 个（1 / 2–4 / 5 及以上）。
4. 重新构建。缺少译文的文字显示中文原文。
