(async (operation, params) => {
  if (location.protocol !== "app:" || location.hostname !== "-" ||
      location.pathname !== "/index.html" || document.visibilityState !== "visible") {
    throw new Error("Codex 窗口尚未就绪");
  }

  const scripts = [...document.scripts].map(script => script.src)
    .filter(url => /^app:\/\/-\/assets\/[^/]+\.js$/.test(url));
  const entries = await Promise.allSettled(scripts.map(url => import(url)));
  let context;
  let selector;
  for (const entry of entries) {
    const runtime = entry.value?.__webpack_require__;
    if (!runtime?.c) continue;
    const win = runtime.c.iDH4?.exports;
    const getter = [win?.lv, win?.l].find(fn => typeof fn === "function" && fn.length === 0);
    if (!getter) continue;
    const candidate = getter();
    const selectors = runtime.c.Biv6?.exports;
    const candidateSelector = getter === win?.lv ? selectors?.E_ : selectors?.hO;
    if (!candidate?.scope?.get || !candidateSelector) continue;
    context = candidate;
    selector = candidateSelector;
    break;
  }
  if (!context || !selector) throw new Error("当前桌面版本不支持远程审批");

  const threadId = params?.threadId;
  if (typeof threadId !== "string" || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(threadId)) {
    throw new Error("会话编号无效");
  }
  const state = context.scope.get(selector, { hostId: "local", threadId });
  if (state != null && !Array.isArray(state.requests)) {
    throw new Error("当前桌面版本无法读取审批状态");
  }
  const methods = new Map([
    ["item/commandExecution/requestApproval", "command"],
    ["item/fileChange/requestApproval", "file"],
    ["item/permissions/requestApproval", "permissions"],
    ["item/tool/requestUserInput", "questions"],
  ]);
  const requests = (state?.requests || [])
    .filter(request => request?.params?.threadId === threadId &&
      !request.completed && methods.has(request.method))
    .map(({ id, method, params: requestParams }) => ({ id, method, params: requestParams }));

  const describe = (packet, id) => {
    const kind = methods.get(packet.method);
    const requestParams = packet.params;
    if (!kind || !requestParams?.threadId || packet.id == null || !requestParams.turnId) return null;
    if (kind === "questions") {
      if (!Array.isArray(requestParams.questions) || !requestParams.questions.length) return null;
      return {
        id,
        kind,
        questions: requestParams.questions.map(question => ({
          title: question.question,
          header: question.header,
          secret: Boolean(question.isSecret),
          options: question.options || [],
        })),
      };
    }
    const details = [
      requestParams.command,
      requestParams.cwd && `工作目录  ${requestParams.cwd}`,
      requestParams.grantRoot && `授权目录  ${requestParams.grantRoot}`,
      requestParams.networkApprovalContext,
      requestParams.permissions,
      requestParams.additionalPermissions,
      requestParams.changes,
    ].filter(Boolean);
    const choices = Array.isArray(requestParams.availableDecisions)
      ? requestParams.availableDecisions
      : ["accept", "decline"];
    return {
      id,
      kind,
      reason: requestParams.reason || "",
      details: details.map(value => typeof value === "string" ? value : JSON.stringify(value, null, 2)).join("\n"),
      allow: choices.includes("accept"),
      deny: choices.includes("decline") || choices.includes("cancel"),
    };
  };

  if (operation === "pending") {
    return requests.map(request => describe(request, `desktop-${String(request.id)}`)).filter(Boolean);
  }
  if (operation !== "respond") throw new Error("不支持的审批操作");

  const promptId = params?.promptId;
  const packet = requests.find(request => `desktop-${String(request.id)}` === promptId);
  if (!packet) throw new Error("请求已处理或已失效，请刷新会话");
  const view = describe(packet, promptId);
  const decision = params?.decision;
  const answers = params?.answers;
  let result;
  if (view.kind === "questions") {
    if (decision !== "answer" || !Array.isArray(answers) ||
        answers.length !== packet.params.questions.length ||
        answers.some(value => typeof value !== "string" || !value.trim() || value.length > 12000)) {
      throw new Error("请回答所有问题");
    }
    result = {
      answers: Object.fromEntries(packet.params.questions.map((question, index) => [
        question.id,
        { answers: [answers[index]] },
      ])),
    };
  } else {
    if (!["accept", "decline"].includes(decision) ||
        (decision === "accept" && !view.allow) ||
        (decision === "decline" && !view.deny)) {
      throw new Error("无效的授权选项");
    }
    if (view.kind === "permissions") {
      const permissions = {};
      if (decision === "accept") {
        for (const key of ["fileSystem", "network"]) {
          if (packet.params.permissions?.[key] != null) permissions[key] = packet.params.permissions[key];
        }
      }
      result = { permissions, scope: "turn" };
    } else {
      result = {
        decision: decision === "decline" &&
          Array.isArray(packet.params.availableDecisions) &&
          !packet.params.availableDecisions.includes("decline")
          ? "cancel"
          : decision,
      };
    }
  }

  const manager = context.getManagerForHost?.(context.scope, "local");
  if (!manager) throw new Error("当前桌面版本不支持远程审批");
  switch (packet.method) {
    case "item/commandExecution/requestApproval":
      await manager.replyWithCommandExecutionApprovalDecision(threadId, packet.id, result.decision);
      break;
    case "item/fileChange/requestApproval":
      await manager.replyWithFileChangeApprovalDecision(threadId, packet.id, result.decision);
      break;
    case "item/permissions/requestApproval":
      await manager.replyWithPermissionsRequestApprovalResponse(threadId, packet.id, result);
      break;
    case "item/tool/requestUserInput":
      await manager.replyWithUserInputResponse(threadId, packet.id, result);
      break;
    default:
      throw new Error("不支持的审批类型");
  }
  return { answered: true };
})
