# Beetroot Native

保留 Beetroot 的深色界面、粉色强调色与“搜索—分类—历史—操作栏”布局，使用 Rust + Slint 原生绘制。没有 WebView、AI、云同步、遥测或自动更新。

- 文字、HTML、PNG 和资源管理器单张 PNG 文件复制；后台使用 Windows 剪贴板事件。
- 默认 `Ctrl+反引号` 呼出，Enter 或双击粘贴，Esc 隐藏。Ctrl+P 预览，Alt+T 本地文字工具。
- 搜索、收藏、备注、来源筛选、批量操作、按需 Windows OCR。
- 图片列表显示缩略图：后台单线程按可见范围解码，最多缓存 48 张 128×80 缩略图，隐藏窗口时释放。
- 托盘菜单、暂停、开机启动；主题、字号、热键、纯文本/原格式粘贴可配置。
- 快捷键设置点击录入框后直接按组合键，Esc 取消、Tab 移开；保存后生效，被占用时保留原绑定。
- SQLite 持久化，自包含备份与 JSON 导入导出；首次启动只读导入旧版历史，保留原库。
- 设置按常规、外观、数据和关于分组；备注提供完整的编辑区域，窗口使用原生圆角。
- 在“设置 → 数据 → 更改目录并重启”选择已创建的本地空文件夹，复制并验证历史、图片和已保存设置后重启，原目录保留。

默认历史上限 500 条。初始数据位置为 `%LOCALAPPDATA%\BeetrootNative`；更改后的位置记录在 `%LOCALAPPDATA%\BeetrootNativeHost\profile.json`。指定 `--profile` 的独立实例不能更改默认数据位置。迁移使用已保存的设置，请先保存偏好再更改目录。旧版的主题、开机启动等偏好不自动复制，请在原生版设置中调整。

自动粘贴只接受呼出时保存、仍有效的目标窗口；目标变化或修饰键未释放时只复制。密码管理器排除标记会阻止记录。PNG 限制 16 MiB、16,777,216 像素和 64 MiB 解码分配；OCR 另受 Windows 语言包及图片边长限制。

构建：Windows x64、MSVC、Rust 1.95，执行 `cargo build --release --locked`。测试：`cargo test --release --locked`。构建产物为 `target/release/beetroot-native.exe`。

运行 `native-runtime-test --run-owned-tests --app-exe <绝对exe路径>` 可执行显式验收：先保存原剪贴板所有可物化格式，只向自己的测试窗口注入输入，最后恢复剪贴板。无法完整保存时会在写入前中止。此工具不会由应用自动运行。

运行 `beetroot-native --smoke --profile <独立测试目录> --ui-checks` 可执行鼠标命中验收，检查分类、缩略图、多选、备注、设置、暂停与关闭。它会在指定目录写入合成记录和界面截图，不操作系统剪贴板。不要指定真实历史目录。

原项目及搜索算法、图标与主题的版权归各自作者；见 LICENSE、NOTICE 和第三方许可证。设置中的“关于”包含 Slint attribution。
