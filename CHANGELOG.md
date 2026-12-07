


## [0.6.0](https://github.com/jayi0908/AsumiGal/compare/v0.5...v0.6.0) (2026-12-07)

### ⚙️ Miscellaneous Tasks

- Update CHANGELOG.md for v0.5 ([8bb5cfd](https://github.com/jayi0908/AsumiGal/commit/8bb5cfdecc8339bd5dc85ec28f0cefcbd4937a6a))
- Release v0.6.0 ([49fb294](https://github.com/jayi0908/AsumiGal/commit/49fb29491f84090a8607831d2201da30049f4be5))

### ✨ Features

- Update layout using liquild glass code (from SJMCL, license updated and annoucement added) ([65cfe9e](https://github.com/jayi0908/AsumiGal/commit/65cfe9e273ab2bfa68c1ef9736603b7dbb5c9c86))
- Update touchgal search and add internel search to discovery page ([98675fd](https://github.com/jayi0908/AsumiGal/commit/98675fda3aada094621ebd7fb93ea9d978ee56ac))
- Implement screenshot functionality ([5b1c93e](https://github.com/jayi0908/AsumiGal/commit/5b1c93e7c171b9ea17f6c50361930228beb54055))
- Update @tauri-apps/api and @tauri-apps/cli dependencies to latest versions ([2ff2a38](https://github.com/jayi0908/AsumiGal/commit/2ff2a388d5711a032e2ef3f82a17c50a4675af7d))
- Add custom screenshot directory support and update related functionality ([1da751f](https://github.com/jayi0908/AsumiGal/commit/1da751fedead96128866fb4cad86191d90eda055))
- Add screenshot target option for focused application and update related functionality ([06715cc](https://github.com/jayi0908/AsumiGal/commit/06715ccff7fe958cd05c91b1a18e732713b474f4))
- Fix screen recording  permission handling ([d7df001](https://github.com/jayi0908/AsumiGal/commit/d7df0016bfc59b9e08388c064b43d0e27e9ea7bf))
- Update tauri configuration for macOS signing ([782d71f](https://github.com/jayi0908/AsumiGal/commit/782d71f940205d033b3a900b8e4c1cd5535978c4))
- Enhance screenshot handling with real process tracking and debounced directory input ([e52bb38](https://github.com/jayi0908/AsumiGal/commit/e52bb382fac76f2dbc20b086cc389fbd75066cd9))
- Implement CLI command handling, optimize memory management ([30a73bb](https://github.com/jayi0908/AsumiGal/commit/30a73bbc96f964d2f8612ce511615ef359bb5bb0))
- Refactor backend interactions and enhance DiscoveryPage with VNDB search functionality ([5ed49a5](https://github.com/jayi0908/AsumiGal/commit/5ed49a5725d4893e401640c59c361552fc879660))
- Enhance UI components and improve theme context, add log recording properties ([29ca178](https://github.com/jayi0908/AsumiGal/commit/29ca178632f02600153cf6d5d3d3c6b60e3f77a9))
- Add WebDAV cloud sync, HD screenshot & vocal capture, and heatmap play-time tooltips ([4d62e23](https://github.com/jayi0908/AsumiGal/commit/4d62e237f6b56e70209d665ba35596fe832d0129))

### 🐛 Bug Fixes

- Make ScreenCaptureKit audio capture on-demand, filter titlebar pills in screenshots, and redesign app icon ([9c02ab5](https://github.com/jayi0908/AsumiGal/commit/9c02ab5cda73d47a37b9d9373a88c2334da1771d))




## [0.5](https://github.com/jayi0908/AsumiGal/compare/v0.4.0...v0.5) (2026-08-14)

### ⚙️ Miscellaneous Tasks

- Update CHANGELOG.md for v0.4.0 ([b347866](https://github.com/jayi0908/AsumiGal/commit/b3478664f8b2bb5d216c5cc9ef3836746a1a4530))
- Release v0.5.0 ([581f5c5](https://github.com/jayi0908/AsumiGal/commit/581f5c5b30e7d233f0e81a81c2245c4bf11aa7d1))

### ✨ Features

- Add command line arguments, environment variables, and working directory support for game instances ([b60bfc2](https://github.com/jayi0908/AsumiGal/commit/b60bfc209d37ffa82ce9befce70830de81bb0079))
- Modify the layout of instance setting page with different views, sorting conditions and status flag, improve displaying of contextual hints. ([29da0c7](https://github.com/jayi0908/AsumiGal/commit/29da0c7a8762b1c8724861aaac7db4de54833485))

### 🐛 Bug Fixes

- Update API URLs and fix the bottle selection logic in Instances and Settings pages ([a4a0875](https://github.com/jayi0908/AsumiGal/commit/a4a08750339c2bb2cf4a70c61ceb9be141f96fc2))




## [0.4.0](https://github.com/jayi0908/AsumiGal/compare/v0.3.0...v0.4.0) (2026-07-18)

### ⚙️ Miscellaneous Tasks

- Release v0.4.0 ([721eef1](https://github.com/jayi0908/AsumiGal/commit/721eef169e21f11f095d2c0bcb3b45ede4cb197e))

### ✨ Features

- 添加实例 dry run 模式，修复实例脚本无法执行的问题 ([5121492](https://github.com/jayi0908/AsumiGal/commit/51214927883c1755de9207a90dc0c567f37d01d0))

### 🐛 Bug Fixes

- 修复 dry run 时长错误记录的问题 ([5f3cdfe](https://github.com/jayi0908/AsumiGal/commit/5f3cdfe1333e75f466d2cd121254a5be8210be4c))

### 🚜 Refactor

- Rename project, update related docs and add github workflows ([1ec7704](https://github.com/jayi0908/AsumiGal/commit/1ec7704107ef8925445308f3532e972695021402))




## [0.3.0](https://github.com/jayi0908/AsumiGal/compare/v0.2.0...v0.3.0) (2026-05-10)

### ✨ Features

- 添加对 Parallels Desktop 虚拟机应用的支持，更新相关配置与实例逻辑 ([544c360](https://github.com/jayi0908/AsumiGal/commit/544c3606c3187b2094270b2ff81c039922e413a9))
- 添加对 Mac .app 应用的支持，修复了不支持本地图片加载的问题 ([3cc6443](https://github.com/jayi0908/AsumiGal/commit/3cc64436ce6458e2479cad08730be40f71e68f21))
- 添加实例的终止与磁盘迁移功能，更新版本为 0.3.0 ([52dc06f](https://github.com/jayi0908/AsumiGal/commit/52dc06f65425f2d6284e9e8c88c42eb2e526067d))




## [0.2.0](https://github.com/jayi0908/AsumiGal/compare/v0.1.0...v0.2.0) (2026-02-28)

### ✨ Features

- 修改导入逻辑与实例界面，支持可执行程序导入后自动爬取信息补全与批量导入 ([1cf622a](https://github.com/jayi0908/AsumiGal/commit/1cf622aac56deaeeb6cea535d145db7ffefa2ce5))

### 🐛 Bug Fixes

- 更新配置文件中软件版本为 0.2.0 ([ddb77f0](https://github.com/jayi0908/AsumiGal/commit/ddb77f0c99aa4158c87975f4d4b4188642d03155))




## [0.1.0](https://github.com/jayi0908/AsumiGal/releases/tag/v0.1.0) (2026-01-31)

### ✨ Features

- Add basic Layout and Settings components, implement Toast notifications and Theme context ([2a5d0c7](https://github.com/jayi0908/AsumiGal/commit/2a5d0c7b3d3722495268f5e2a5adc27cdf92b034))


