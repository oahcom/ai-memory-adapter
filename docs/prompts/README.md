# 可复用主提示词库（AD / AIMB 工程协同规范）

本目录收录中文规范版**可复用主提示词库**，沉淀自 AD（`oahcom/ai-memory-adapter`）与 AIMB（`oahcom/AiMemoryBrainArchitecture`）的多轮架构审计、OpenCode 调度规范与独立冷启动 L3 审查实践。

- **完整合集**：[ENGINEERING_MASTER_PROMPT_LIBRARY.md](ENGINEERING_MASTER_PROMPT_LIBRARY.md)

## 文件目录

| 模块 | 文件 | 适用场景 |
| --- | --- | --- |
| 全局契约 | [00_GLOBAL_OPERATING_CONTRACT.md](00_GLOBAL_OPERATING_CONTRACT.md) | 跨仓操作硬约束、事实源与禁止事项 |
| 模板 T1 | [T1_legacy_fleet_freeze_audit.md](T1_legacy_fleet_freeze_audit.md) | 存量会话冻结与盘点审计 |
| 模板 T2 | [T2_research_first_architecture_discovery.md](T2_research_first_architecture_discovery.md) | 先研究后设计：模块架构盘点与证据账本 |
| 模板 T3 | [T3_test_and_gate_authenticity_audit.md](T3_test_and_gate_authenticity_audit.md) | 测试真实性与 CI 门禁防伪审计 |
| 模板 T4 | [T4_governance_pr_hygiene_convergence.md](T4_governance_pr_hygiene_convergence.md) | PR 治理卫生、Claim 与基线收敛 |
| 模板 T5 | [T5_bounded_s1_authoring.md](T5_bounded_s1_authoring.md) | 有界 S1 最小可验证切片实现 |
| 模板 T6 | [T6_cold_start_l3_review.md](T6_cold_start_l3_review.md) | 独立冷启动 L3 对抗式审查 |
| 模板 T7 | [T7_blocked_pr_triage_rebase.md](T7_blocked_pr_triage_rebase.md) | 阻塞 PR 分诊、Rebase 与重启修复 |
| 模板 T8 | [T8_release_train_owner_audit.md](T8_release_train_owner_audit.md) | 发布列车与 Owner 放行终审 |
| 路由原则 | [09_lifecycle_routing_and_principles.md](09_lifecycle_routing_and_principles.md) | 按阶段选择模板的路由规则与核心原则 |
| 通用前缀 | [10_universal_invocation_header.md](10_universal_invocation_header.md) | 每次会话投递前必附的通用调用头 |
