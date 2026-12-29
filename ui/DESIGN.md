# 界面设计

一份 NSH TSX，先出网页管理页，托盘以后共用。外观照 `ui/src/ui` 里现有的一套，不另发明。

## 规矩

- 目标：网页（宽屏，窄于 760 换成底部导航）和 Windows 托盘。
- 颜色只在 theme.json，浅色深色各一套。页面写 tone，不写颜色。
- 每种控件只有一份尺寸，在 src/ui/tokens.ts 的 SIZE：按钮、小按钮、输入框（下拉、筛选框同一份）、卡片标题、药丸。
- 字号：正文 14，小字 12，对话框标题 16，页标题 20，大数字 24。字重只有 400 和 600。数字前后的符号和单位用小一号的灰字。
- 名词写成字，不画成图标：WS、流式、非流式、重试、接口名都写出来。图标只配在字或数字旁边。没有问题就不画。
- 界面用词照 docs/plans/105 第 6 节的固定用词，中英文都是。说明只写后果，一眼能懂的不加说明。
- 名字和数字能点的都通向请求页并筛好，统一用 routes.ts 的 toRequests。
- 页面只从 src/ui 拿控件，文字用 src/text.ts，接口用 src/api.ts，跳转用 src/shell/routes.ts。

## 药丸

1. 类别（接口、思考、流式、档位、客户端类型、标签）用药丸；状态用 StateMark、StatusMark（图标加彩色字）；数量用图标加数字。
2. 只有一个尺寸：高 18，左右各 7，字 12、字重 400，圆角 9，浅底。没有描边，没有深底白字。页面不许另写。
3. 按内容定宽。表格里药丸向外挂出 7，字和表头、同列各行、第二行图标对齐。由 DataTable 做：列上写 pills，不要在 cell 里自己摆。
4. 接口四种各一色；思考用 effortPill，none、minimal、low 灰，medium 深灰，high、xhigh、max 橙色三档；其余灰。黄只给无价格，红只给失败。
5. 跟在文字后的标签（272K、fast、1h）写在列的 tags，靠列的右边对齐。
6. 流式、非流式放在“用时”格第二行右半格，从首字图标那条线开始。接口列第一行是接口和灰色 WS，第二行只在换了接口时写“→ 上游接口”。
7. 改完用脚本量：每列药丸的文字边缘和表头相差不超过 0.5px，全站药丸的高、字号、左右空、圆角各只有一个值。药丸带 testID="pill"。

## 控件

Button、IconButton、CopyButton、Pill、FilterChip、StateMark、StreamPill、ProtocolPill、Protocols、Brand、Client、Select、Segmented、Switch、Checkbox、TextField、SearchField、Field、EditField、Dialog、Confirm、Drawer、Card、Stats、Bar、Dots、Mini、Empty、DataTable、Amount、MoreMenu、FloatBar、Grip、createDrop、toast、tip、Icon。

- 数字列给 amount，小数点和单位自动对齐。表格外要有高度（min-h-0 flex-1）。卡片里的短表给 fit={最多行数}，不要自己算高度（手机上会多出空白）。
- cell 和 card 的 row 是函数，格子会复用，要在 JSX 里现读。
- 能撤销的直接做并给撤销；不能撤销的才用 Confirm。
- 行里最多三个操作：测试、更多、开关。其余放进 MoreMenu。勾了几行以后的操作放 FloatBar。
- 要拖动排序或就地展开的用 NSH 的 List，不用 DataTable，例子是渠道页。

## 顶栏和弹层

- 侧栏和顶栏没有底色和边框，和页面同色。页名之外还要显示别的（面包屑）时，页面导出 `XxxTitle`，在 Shell.tsx 的 `TITLES` 登记一行。深浅色按钮在侧栏底部，窄屏在顶栏右边。
- 每页的主操作（时间范围、刷新、添加按钮）放顶栏右边，在深浅色按钮左边，页面内容里不另起一行。页面导出 `XxxHead`（片段，不带外框），在 src/shell/Shell.tsx 的 `HEADS` 登记一行。添加按钮用 `<Button variant="primary" icon="plus" text="添加渠道" />`，窄屏顶栏放不下的时间范围挪进页面内容。
- Dialog 居中靠弹层上的 `m-auto`。
- 提示条画在最上面那层弹层里（useLayer），新加的弹层控件要放 `<Toasts />`。窄屏抬高到底部导航之上。

## 动效

| 哪里 | 怎么动 |
| --- | --- |
| 悬停 | 底色 120 毫秒 |
| 按下 | 缩到 0.97，减少动效时不缩 |
| 菜单、下拉、小窗 | 140 毫秒，从 0.97 淡入 |
| 提示 | 淡入 100 毫秒 |
| 底部消息 | 200 毫秒，上移 8 |
| 进行中 | 图标转，减少动效时不转 |
| 压缩分隔线 | 不动，浮在行顶，不改行高 |

## 请求页

- “压缩”灰药丸在会话格第二行（窄屏在卡片第一行），点它只看压缩，再点取消。Tokens 格第二行这时写“前 → 后”。
- 看一场对话时，压缩那一行上方一条细线（DataTable 的 ruled）；窄屏卡片在这条线下写“这里压缩过，前→后”。
- 列宽和窄控件宽度在 src/ui/widths.ts。用时格左半定宽，流式药丸的位置不随数字变。
- 经过的时间用 text.lasted：取最大的两级。
