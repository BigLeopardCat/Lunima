async (page, args) => {
    const guardKey = Symbol.for('lunima.native-form.v1');

    // This callback runs in the main document. The site cannot execute scripts while the guard is active.
    function inspect(input) {
        if (location.href !== input.page || document.contentType !== 'text/html' || !document.body ||
            document.querySelector('base, iframe, frame, object, embed, portal, [form], meta[http-equiv="refresh" i]'))
            return null;
        const [form, ...others] = document.forms;
        if (!form || others.length || !form.hasAttribute('action') || !form.getAttribute('action').trim() ||
            form.method !== 'post' || form.enctype !== 'application/x-www-form-urlencoded' ||
            form.hasAttribute('target') || form.hasAttribute('novalidate') || form.hasAttribute('accept-charset'))
            return null;
        const action = new URL(form.action);
        if (action.origin !== location.origin || action.username || action.password || action.hash || action.href.length > 2048)
            return null;

        const allowed = (element, names) => element.getAttributeNames().every(name => names.includes(name));
        const visible = element => !element.closest('[hidden], [inert], [aria-hidden="true" i]') &&
            element.checkVisibility({opacityProperty: true, visibilityProperty: true, contentVisibilityAuto: true}) &&
            element.getBoundingClientRect().width > 0 && element.getBoundingClientRect().height > 0;
        const sensitive = /(?:^|[^a-z])(?:pass(?:word|wd|code|phrase)?|credentials?|secret|user(?:name)?|login|account|token|otp|pin|csrf|nonce|ssn|auth|card|cvv|cvc|api[\s_-]*key)(?:$|[^a-z])|密码|口令|凭据|账号|验证码|令牌|密钥|保密|银行卡|身份证/i;
        const names = new Set();
        const fields = [];
        const controls = [];
        let submitters = 0;
        const common = ['name', 'id', 'class', 'required', 'placeholder', 'autocomplete', 'maxlength', 'minlength'];
        for (const element of form.querySelectorAll('input, textarea, button, select, output, fieldset, datalist, [name]')) {
            if (element.form !== form || !visible(element) || element.matches(':disabled')) return null;
            const tag = element.localName;
            if ((tag === 'button' || tag === 'input') && element.type === 'submit') {
                if (++submitters > 1 || !allowed(element, ['type', 'id', 'class', 'value'])) return null;
                continue;
            }
            const text = tag === 'input' && element.type === 'text' &&
                (!element.hasAttribute('type') || element.getAttribute('type').toLowerCase() === 'text');
            const textarea = tag === 'textarea';
            if ((!text && !textarea) || !allowed(element, text ? [...common, 'type', 'size'] : [...common, 'rows', 'cols']) ||
                !/^[A-Za-z][A-Za-z0-9_-]{0,63}$/.test(element.name) || names.has(element.name) ||
                element.defaultValue !== '' || (element.hasAttribute('autocomplete') && element.autocomplete !== 'off') ||
                (!input.check && element.value !== '')) return null;
            const labels = Array.from(element.labels || []);
            if (labels.some(label => !visible(label))) return null;
            const label = labels.map(item => item.innerText.trim()).filter(Boolean).join(' ') || element.name;
            const identifiers = [element.name, element.id, label, element.placeholder].join(' ').replace(/([a-z0-9])([A-Z])/g, '$1 $2');
            if (label.length > 128 || /[\p{Cc}\p{Cf}]/u.test(label) || sensitive.test(identifiers)) return null;
            names.add(element.name);
            fields.push({name: element.name, label});
            controls.push(element);
        }
        if (!fields.length || fields.length > 12 || form.elements.length !== fields.length + submitters) return null;
        const markup = document.documentElement.outerHTML;
        if (markup.length > 128_000 || (input.check && markup !== input.markup)) return null;

        if (input.values !== null) {
            if (Object.keys(input.values).length !== fields.length) return null;
            for (const element of controls) {
                if (!Object.hasOwn(input.values, element.name)) return null;
                const value = input.values[element.name];
                if (typeof value !== 'string' || !value.trim() || /[\p{Cc}\p{Cf}]/u.test(value.replaceAll('\n', '')) ||
                    (element.localName === 'input' && value.includes('\n')) ||
                    (element.minLength >= 0 && value.length < element.minLength) ||
                    (element.maxLength >= 0 && value.length > element.maxLength) ||
                    (input.check && element.value !== value)) return null;
                if (!input.check) element.value = value;
            }
            if (!HTMLFormElement.prototype.checkValidity.call(form)) return null;
            const entries = Array.from(new FormData(form));
            if (entries.length !== fields.length || entries.some(([name, value], index) =>
                fields[index].name !== name || value !== input.values[name])) return null;
            if (input.submit) HTMLFormElement.prototype.submit.call(form);
        }
        return {action: action.href, fields, markup};
    }

    function receipt(expected) {
        if (location.href !== expected || document.contentType !== 'text/html' || !document.body ||
            !document.body.checkVisibility({opacityProperty: true, visibilityProperty: true, contentVisibilityAuto: true}) ||
            document.querySelector('meta[http-equiv="refresh" i]')) return null;
        const text = document.body.innerText;
        if (!text.trim()) return null;
        const limit = 12_000;
        const cut = text.charCodeAt(limit - 1);
        const end = cut >= 0xd800 && cut <= 0xdbff ? limit - 1 : limit;
        return {url: location.href, snapshot: text.slice(0, end), truncated: text.length > end};
    }

    async function forward(protocol, requestId, action, origin, body) {
        // Chromium can replay even a native POST after the server receives it and then loses
        // the connection. Forward the exact intercepted payload as a one-use stream. A stream
        // has no reusable source for Node fetch's automatic network retries.
        const response = await fetch(action, {
            method: 'POST', credentials: 'omit', redirect: 'manual', duplex: 'half',
            signal: AbortSignal.timeout(10_000), body: new Response(body).body,
            headers: {'content-type': 'application/x-www-form-urlencoded', 'content-length': String(Buffer.byteLength(body)),
                accept: 'text/html', origin, connection: 'close'},
        });
        const contentType = response.headers.get('content-type');
        if (!response.ok || response.url !== action || response.headers.has('refresh') ||
            !/^text\/html(?:\s*;|\s*$)/i.test(contentType || '') || !response.body) {
            await response.body?.cancel();
            return null;
        }
        const reader = response.body.getReader();
        const chunks = [];
        let size = 0;
        while (true) {
            const {value, done} = await reader.read();
            if (done) break;
            size += value.length;
            if (size > 128_000) {
                await reader.cancel();
                return null;
            }
            chunks.push(Buffer.from(value));
        }
        await protocol.send('Fetch.fulfillRequest', {requestId, responseCode: response.status,
            responseHeaders: [{name: 'Content-Type', value: contentType}, {name: 'Cache-Control', value: 'no-store'}],
            body: Buffer.concat(chunks).toString('base64')});
        return {url: action, status: response.status};
    }

    const rejected = {state: 'rejected'};
    const uncertain = {state: 'uncertain'};
    if (args.mode === 'submit') {
        const draft = page[guardKey];
        if (!draft || draft.id !== args.id || draft.phase !== 'prepared' || draft.failed ||
            page.url() !== args.page || page.context().pages().length !== 1 ||
            draft.action !== args.form.action || draft.fields.length !== args.form.fields.length ||
            draft.fields.some((field, index) => field.name !== args.form.fields[index].name ||
                field.label !== args.form.fields[index].label)) return rejected;
        const check = {page: args.page, values: args.values, markup: draft.markup, check: true, submit: false};
        if (!await page.evaluate(inspect, check)) return rejected;

        // Inspect the live draft again in the same main-document callback as the native submission.
        draft.phase = 'submit';
        const navigation = page.waitForNavigation({waitUntil: 'domcontentloaded', timeout: 12_000}).then(() => true, () => false);
        try {
            const sent = await page.evaluate(inspect, {...check, submit: true});
            if (!sent && !draft.postStarted) {
                draft.phase = 'finished';
                return rejected;
            }
        } catch {
            // Submission can destroy the evaluation context while its network request is in flight.
        }
        const navigated = await navigation;
        draft.phase = 'finished';
        if (!draft.postStarted) return rejected;
        const observed = await draft.forwarding.catch(() => null);
        if (!navigated || draft.failed || !observed || page.url() !== observed.url ||
            page.context().pages().length !== 1) return uncertain;
        const evidence = await page.evaluate(receipt, observed.url).catch(() => null);
        return evidence ? {state: 'complete', page: evidence, status: observed.status} : uncertain;
    }

    if (page.url() !== 'about:blank' || page.context().pages().length !== 1 || page[guardKey] ||
        (await page.context().cookies()).length || page.context().serviceWorkers().length) return rejected;
    const origin = new URL(args.page).origin;
    const protocol = await page.context().newCDPSession(page);
    const {frameTree} = await protocol.send('Page.getFrameTree');
    const frameId = frameTree.frame.id;
    const draft = {id: args.id, phase: 'open', opened: false, failed: false, postStarted: false, forwarding: null};

    // Guard the main document request and its response. Playwright's origin allowlist alone
    // cannot prevent the browser from following a redirect.
    const paused = async event => {
        const {requestId, request, resourceType, frameId: source, responseStatusCode: status} = event;
        const abort = () => protocol.send('Fetch.failRequest', {requestId, errorReason: 'BlockedByClient'});
        try {
            if (source !== frameId || resourceType !== 'Document') return await abort();
            const url = new URL(request.url);
            if (url.origin !== origin || url.username || url.password || url.hash) {
                draft.failed = true;
                return await abort();
            }
            if (status === undefined && !event.responseErrorReason) {
                if (draft.phase === 'open' && !draft.opened && request.method === 'GET' && request.url === args.page) {
                    draft.opened = true;
                    return await protocol.send('Fetch.continueRequest', {requestId});
                }
                if (draft.phase === 'submit' && !draft.postStarted && request.method === 'POST' &&
                    request.url === draft.action && request.postData === draft.body &&
                    Object.entries(request.headers).some(([key, value]) =>
                        key.toLowerCase() === 'content-type' && value === 'application/x-www-form-urlencoded')) {
                    draft.postStarted = true;
                    draft.forwarding = forward(protocol, requestId, draft.action, origin, draft.body);
                    if (await draft.forwarding) return;
                }
                draft.failed = true;
                return await abort();
            }
            if (status < 200 || status >= 300 || !status || event.responseHeaders?.some(({name}) => name.toLowerCase() === 'refresh') ||
                !event.responseHeaders?.some(({name, value}) =>
                name.toLowerCase() === 'content-type' && /^text\/html(?:\s*;|\s*$)/i.test(value))) {
                draft.failed = true;
                return await abort();
            }
            if (draft.phase !== 'open' || !draft.opened || request.method !== 'GET' || request.url !== args.page) {
                draft.failed = true;
                return await abort();
            }
            await protocol.send('Fetch.continueResponse', {requestId});
        } catch {
            draft.failed = true;
            await abort().catch(() => {});
        }
    };
    protocol.on('Fetch.requestPaused', paused);
    await protocol.send('Emulation.setScriptExecutionDisabled', {value: true});
    await protocol.send('Network.setBypassServiceWorker', {bypass: true});
    await protocol.send('Network.setCacheDisabled', {cacheDisabled: true});
    await protocol.send('Fetch.enable', {patterns: [
        {urlPattern: '*', requestStage: 'Request'}, {urlPattern: '*', requestStage: 'Response'},
    ]});
    page[guardKey] = draft;
    const opened = await page.goto(args.page, {waitUntil: 'domcontentloaded', timeout: 12_000}).catch(() => null);
    if (!opened || !draft.opened || draft.failed || opened.url() !== args.page || page.url() !== args.page) return rejected;
    const form = await page.evaluate(inspect, {page: args.page, values: args.values, check: false, submit: false});
    if (!form || draft.failed) return rejected;

    const {action, fields, markup} = form;
    if (args.mode === 'prepare') {
        draft.action = action;
        draft.fields = fields;
        draft.markup = markup;
        draft.body = new URLSearchParams(fields.map(({name}) => [name, args.values[name].replaceAll('\n', '\r\n')])).toString();
        draft.phase = 'prepared';
    }
    return {state: 'prepared', form: {action, fields}};
}
