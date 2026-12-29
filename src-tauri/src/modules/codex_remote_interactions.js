(async (operation, params) => {
  if (location.protocol !== "app:" || location.hostname !== "-" ||
      location.pathname !== "/index.html") {
    throw new Error("Codex 窗口尚未就绪");
  }

  const threadId = params?.threadId;
  if (typeof threadId !== "string" || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(threadId)) {
    throw new Error("会话编号无效");
  }

  const scripts = [...document.scripts].map(script => script.src)
    .filter(url => /^app:\/\/-\/assets\/[^/]+\.js$/.test(url));
  const entries = await Promise.allSettled(scripts.map(url => import(url)));
  const runtimes = [];
  for (const entry of entries) {
    const runtime = entry.value?.__webpack_require__;
    if (runtime?.m && runtime?.c) runtimes.push(runtime);
  }

  const isContext = value => !!value && typeof value === "object" &&
    value.scope && typeof value.scope.get === "function" &&
    typeof value.getManagerForHost === "function";
  const READ_ERROR = Object.freeze({ __codexReadError: true });
  const isRequestsState = state => state !== READ_ERROR &&
    (state == null || (typeof state === "object" && Array.isArray(state.requests)));
  const isBareVarGetter = value => {
    if (typeof value !== "function" || value.length !== 0) return false;
    const src = Function.prototype.toString.call(value).replace(/\s+/g, "");
    return /^\(\)=>[A-Za-z_$][\w$]*$/.test(src) ||
      /^function[^(]*\(\)\{return[A-Za-z_$][\w$]*;?\}$/.test(src);
  };
  const readScope = (context, selector, targetThreadId) => {
    try { return context.scope.get(selector, { hostId: "local", threadId: targetThreadId }); }
    catch { return READ_ERROR; }
  };
  const readCachedExport = (rt, moduleId, key) => {
    try { return rt?.c[moduleId]?.exports?.[key]; }
    catch { return undefined; }
  };

  let context = null;
  let selector = null;
  let resolvedRef = null;

  // Reuse previously resolved refs in this page (pure store reads on cached hits).
  const cached = window.__codexRemoteInteractionRefs;
  if (cached) {
    const rt = runtimes[cached.rtIndex];
    if (rt?.c[cached.ctxModuleId] && rt?.c[cached.selModuleId]) {
      const cFn = readCachedExport(rt, cached.ctxModuleId, cached.ctxKey);
      let c = null;
      try {
        if (typeof cFn === "function" && cFn.length === 0) c = cFn();
        else if (isContext(cFn)) c = cFn;
      } catch {}
      const sel = readCachedExport(rt, cached.selModuleId, cached.selKey);
      if (isContext(c) && sel && isRequestsState(readScope(c, sel, threadId))) {
        context = c;
        selector = sel;
      }
    }
    if (!context || !selector) {
      try { window.__codexRemoteInteractionRefs = undefined; } catch {}
    }
  }

  if (!context || !selector) {
    let ctxRef = null;
    const contextModules = [];
    for (let r = 0; r < runtimes.length; r++) {
      const rt = runtimes[r];
      if (rt.c.iDH4?.exports) contextModules.push({ rtIndex: r, moduleId: "iDH4" });
      for (const id of Object.keys(rt.m)) {
        if (id === "iDH4" || !rt.c[id]) continue;
        const src = Function.prototype.toString.call(rt.m[id]);
        if (src.includes("getManagerForHost") && src.includes("abortController")) {
          contextModules.push({ rtIndex: r, moduleId: id });
        }
      }
    }
    for (const item of contextModules) {
      if (context) break;
      let exp;
      try { exp = runtimes[item.rtIndex].c[item.moduleId]?.exports; } catch { continue; }
      if (!exp) continue;
      const keys = Object.keys(exp);
      keys.sort((a, b) => {
        let va, vb;
        try { va = exp[a]; } catch { va = null; }
        try { vb = exp[b]; } catch { vb = null; }
        return (isBareVarGetter(va) ? 0 : 1) - (isBareVarGetter(vb) ? 0 : 1);
      });
      for (const key of keys) {
        let fn;
        try { fn = exp[key]; } catch { continue; }
        if (typeof fn !== "function" || fn.length !== 0) continue;
        try {
          const c = fn();
          if (isContext(c)) {
            context = c;
            ctxRef = { rtIndex: item.rtIndex, ctxModuleId: item.moduleId, ctxKey: key };
            break;
          }
        } catch {}
      }
    }

    if (context) {
      const selCandidates = [];
      const pushCand = (rtIndex, moduleId, key) => {
        if (!key) return;
        if (!selCandidates.some(c => c.rtIndex === rtIndex && c.moduleId === moduleId && c.key === key)) {
          selCandidates.push({ rtIndex, moduleId, key });
        }
      };
      for (let r = 0; r < runtimes.length; r++) {
        if (runtimes[r].c.Biv6?.exports) {
          for (const key of ["E_", "hO", "YK"]) pushCand(r, "Biv6", key);
        }
        if (runtimes[r].c.qFGj?.exports) {
          for (const key of ["YK", "E_", "hO"]) pushCand(r, "qFGj", key);
        }
      }
      for (let r = 0; r < runtimes.length; r++) {
        const rt = runtimes[r];
        for (const id of Object.keys(rt.m)) {
          if (!rt.c[id]) continue;
          const s = Function.prototype.toString.call(rt.m[id]);
          if (s.length > 250000) continue;
          if (s.includes("requests") && s.includes("pendingRequest") &&
              (s.includes("threadId") || s.includes("hostId"))) {
            let exp;
            try { exp = rt.c[id].exports; } catch { continue; }
            for (const key of Object.keys(exp || {})) {
              let v;
              try { v = exp[key]; } catch { continue; }
              if (v && typeof v === "object") pushCand(r, id, key);
            }
          }
        }
      }

      let tested = 0;
      for (const cand of selCandidates) {
        if (tested++ >= 160) break;
        const v = readCachedExport(runtimes[cand.rtIndex], cand.moduleId, cand.key);
        if (!v || typeof v !== "object") continue;
        const st = readScope(context, v, threadId);
        if (isRequestsState(st) && (st == null || "pendingRequest" in st)) {
          selector = v;
          if (ctxRef) resolvedRef = { ...ctxRef, selModuleId: cand.moduleId, selKey: cand.key };
          break;
        }
      }
      if (!selector) {
        let fallbackTested = 0;
        for (const cand of selCandidates) {
          if (fallbackTested++ >= 160) break;
          const v = readCachedExport(runtimes[cand.rtIndex], cand.moduleId, cand.key);
          if (!v || typeof v !== "object") continue;
          if (isRequestsState(readScope(context, v, threadId))) {
            selector = v;
            if (ctxRef) resolvedRef = { ...ctxRef, selModuleId: cand.moduleId, selKey: cand.key };
            break;
          }
        }
      }
    }

    if (resolvedRef) {
      try { window.__codexRemoteInteractionRefs = resolvedRef; } catch {}
    }
  }

  if (!context || !selector) throw new Error("当前桌面版本不支持远程审批");

  const rawState = readScope(context, selector, threadId);
  const state = rawState === READ_ERROR ? {} : rawState;
  if (state != null && !Array.isArray(state.requests)) {
    throw new Error("当前桌面版本无法读取审批状态");
  }
  const methods = new Map([
    ["item/commandExecution/requestApproval", "command"],
    ["item/fileChange/requestApproval", "file"],
    ["item/permissions/requestApproval", "permissions"],
    ["item/tool/requestUserInput", "questions"],
  ]);
  const targetThreadLower = threadId.toLowerCase();
  const requests = (state?.requests || [])
    .filter(request => typeof request?.params?.threadId === "string" &&
      request.params.threadId.toLowerCase() === targetThreadLower &&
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
