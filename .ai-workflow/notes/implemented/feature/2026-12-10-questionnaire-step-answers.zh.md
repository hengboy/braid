# 询问对话框：逐题序号式回答与用户气泡历史

## Context

待处理的 `user_input_question` 原本在一个表单里平铺所有字段，选项以自动换行的横向按钮组展示，
顶部还有一个独立的回答组件承载已解决的历史行。读者反馈该样式不好看，也难以在多问题请求里看清
当前答到第几题。

## Decision

- 题目逐题作答：一次只渲染当前题，带 `Question N of M` 步骤提示；未答完当前必答题时 `Next`/`Submit`
  禁用，`Back` 回到上一题并保留已答内容。全部答完后按题目顺序一次性提交，保持原有
  `answer`/`answers`/`answers_grouped` wire 形状不变。
- 每个候选项独占一行，左侧是 `1、2、3…` 序号，右侧是标题与 provider 提供的说明。存在且仅有一个
  Recommended：provider 给出 `recommended`/`isRecommended`/`preferred`/`default` 时以它为准，否则把
  第一个选项标为推荐。
- 每一题的最后一行是该题的自定义输入行，序号顺延；它算作该题的「其他答案」，输入即取消已选选项，
  反之选择选项会清空输入。provider 显式 `isOther: false` 且存在选项时隐藏该行；没有任何选项的题目
  仍保留输入行，否则无法作答。
- 已解决的问题不再出现在顶部单独的回答组件里，而是在时间线中渲染为读者自己的用户气泡
  （`data-message-author="user"`、`data-question-reply`），题干以弱化小字置于答案上方。

## Consequences

- 面板视觉更接近对话而非表单，多问题请求的推进关系明确。
- 收件箱复用同一个 `QuestionnaireFields`，因此两个入口行为一致。
- 历史不再可折叠，答案始终可见；长答案依赖既有的用户气泡布局，而不是单独的折叠控件。
