(() => {
  const config = window.__KELDSTONE_AUTH_CONFIG__ || {};
  const base = config.base || window.__KELDSTONE_AUTH_BASE__ || "/auth";
  const oauthProviders = Array.isArray(config.oauthProviders) ? config.oauthProviders : [];
  const oauthBase = config.oauthBase || `${base}/oauth`;
  const passkeyBase = config.passkeyBase || `${base}/passkeys`;
  const passkeys = config.passkeys === true;
  const root = document.getElementById("app");
  const path = window.location.pathname;
  const route = path.startsWith(base) ? path.slice(base.length) || "/" : "/";
  const params = new URLSearchParams(window.location.search);
  const el = (tag, props = {}, ...children) => {
    const node = document.createElement(tag);
    for (const [key, value] of Object.entries(props)) {
      if (key === "text") node.textContent = value;
      else if (key.startsWith("on")) node.addEventListener(key.slice(2).toLowerCase(), value);
      else node.setAttribute(key, value);
    }
    for (const child of children.flat()) {
      node.append(child instanceof Node ? child : document.createTextNode(String(child)));
    }
    return node;
  };
  const page = (...children) => {
    root.replaceChildren(el("div", { class: "card" }, ...children));
  };
  const field = (label, type, name) => [
    el("label", { for: name, text: label }),
    el("input", { id: name, name, type }),
  ];
  const show = (message, ok = false) => el("p", { class: ok ? "ok" : "error", text: message });
  const requestAt = async (url, body, method) => {
    const response = await fetch(url, {
      method: method || (body === undefined ? "GET" : "POST"),
      credentials: "same-origin",
      headers: body === undefined ? {} : { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!response.ok) {
      let detail = `${response.status} ${response.statusText}`;
      try {
        const problem = await response.json();
        detail = problem.detail || problem.title || detail;
      } catch {}
      throw new Error(detail);
    }
    if (response.status === 204) return null;
    const text = await response.text();
    return text ? JSON.parse(text) : null;
  };
  const request = (url, body) => requestAt(`${base}${url}`, body);
  const submit = async (button, form, action) => {
    button.disabled = true;
    try {
      await action(form);
    } catch (failure) {
      form.replaceChildren(...form.children, show(failure.message || String(failure)));
    } finally {
      button.disabled = false;
    }
  };
  const navigate = (next) => {
    window.location.assign(base + next);
  };
  const oauthLinks = () =>
    el(
      "div",
      { class: "oauth" },
      el("p", { class: "muted", text: "Continue with" }),
      ...oauthProviders.map((provider) =>
        el("a", {
          class: "button secondary",
          href: `${oauthBase}/${encodeURIComponent(provider)}/start`,
          text: provider,
        }),
      ),
    );
  const withOAuth = (...children) =>
    oauthProviders.length > 0 ? [...children, oauthLinks()] : children;
  const base64UrlToBytes = (value) => {
    const normalized = String(value).replace(/-/g, "+").replace(/_/g, "/");
    const padded = normalized + "===".slice((normalized.length + 3) % 4);
    const binary = atob(padded);
    return Uint8Array.from(binary, (character) => character.charCodeAt(0));
  };
  const bytesToBase64Url = (value) => {
    const bytes = value instanceof Uint8Array ? value : new Uint8Array(value);
    let binary = "";
    for (const byte of bytes) binary += String.fromCharCode(byte);
    return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
  };
  const credentialOptions = (challenge, kind) => {
    const options = structuredClone(challenge.publicKey || challenge);
    options.challenge = base64UrlToBytes(options.challenge);
    if (kind === "create") {
      options.user.id = base64UrlToBytes(options.user.id);
      if (Array.isArray(options.excludeCredentials)) {
        options.excludeCredentials = options.excludeCredentials.map((credential) => ({
          ...credential,
          id: base64UrlToBytes(credential.id),
        }));
      }
    } else if (Array.isArray(options.allowCredentials)) {
      options.allowCredentials = options.allowCredentials.map((credential) => ({
        ...credential,
        id: base64UrlToBytes(credential.id),
      }));
    }
    return options;
  };
  const credentialJson = (credential) => {
    const response = credential.response;
    const body = { clientDataJSON: bytesToBase64Url(response.clientDataJSON) };
    if (response.attestationObject) body.attestationObject = bytesToBase64Url(response.attestationObject);
    if (response.authenticatorData) body.authenticatorData = bytesToBase64Url(response.authenticatorData);
    if (response.signature) body.signature = bytesToBase64Url(response.signature);
    if (response.userHandle) body.userHandle = bytesToBase64Url(response.userHandle);
    return {
      id: credential.id,
      rawId: bytesToBase64Url(credential.rawId),
      type: credential.type,
      response: body,
    };
  };
  const passkeyLogin = async (email) => {
    if (!window.PublicKeyCredential || !navigator.credentials) {
      throw new Error("This browser does not support passkeys.");
    }
    const start = await requestAt(`${passkeyBase}/login/start`, { email });
    const credential = await navigator.credentials.get({
      publicKey: credentialOptions(start.challenge, "get"),
    });
    if (!credential) throw new Error("Passkey sign-in was cancelled.");
    await requestAt(`${passkeyBase}/login/finish`, {
      ceremony_id: start.ceremonyId,
      credential: credentialJson(credential),
    });
    navigate("/account");
  };
  const passkeyRegister = async () => {
    if (!window.PublicKeyCredential || !navigator.credentials) {
      throw new Error("This browser does not support passkeys.");
    }
    const start = await requestAt(`${passkeyBase}/register/start`, undefined, "POST");
    const credential = await navigator.credentials.create({
      publicKey: credentialOptions(start.challenge, "create"),
    });
    if (!credential) throw new Error("Passkey registration was cancelled.");
    await requestAt(`${passkeyBase}/register/finish`, {
      ceremony_id: start.ceremonyId,
      credential: credentialJson(credential),
    });
  };

  if (route === "/" || route === "") {
    page(
      el("h1", { text: "Account" }),
      el("p", { class: "muted", text: "Sign in, create an account, or manage your session." }),
      el("a", { class: "button", href: `${base}/login`, text: "Sign in" }),
      el("a", { class: "button secondary", href: `${base}/register`, text: "Create account" }),
      ...withOAuth(),
      el("nav", {}, el("a", { href: `${base}/password/forgot`, text: "Forgot password" }), el("a", { href: `${base}/magic-link`, text: "Email a magic link" })),
    );
    return;
  }

  if (route === "/login") {
    const form = el("form", {});
    const errorNode = show("");
    const button = el("button", { type: "submit", text: "Sign in" });
    form.append(...field("Email", "email", "email"), ...field("Password", "password", "password"),
      el("label", {}, el("input", { type: "checkbox", name: "remember" }), "Remember me"),
      button, errorNode);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      errorNode.textContent = "";
      submit(button, form, async () => {
        await request("/login", { email: form.email.value, password: form.password.value, remember: form.remember.checked });
        navigate("/account");
      });
    });
    if (passkeys) {
      const passkeyButton = el("button", { class: "secondary", type: "button", text: "Sign in with passkey" });
      passkeyButton.addEventListener("click", () => {
        errorNode.textContent = "";
        submit(passkeyButton, form, async () => {
          if (!form.email.value.trim()) throw new Error("Enter your email address first.");
          await passkeyLogin(form.email.value.trim());
        });
      });
      form.append(passkeyButton);
    }
    page(
      el("h1", { text: "Sign in" }),
      form,
      ...withOAuth(),
      el("nav", {}, el("a", { href: `${base}/register`, text: "Create account" }), el("a", { href: `${base}/password/forgot`, text: "Forgot password" })),
    );
    return;
  }

  if (route === "/register") {
    const form = el("form", {});
    const errorNode = show("");
    const button = el("button", { type: "submit", text: "Create account" });
    form.append(...field("Email", "email", "email"), ...field("Password", "password", "password"), button, errorNode);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      errorNode.textContent = "";
      submit(button, form, async () => {
        await request("/register", { email: form.email.value, password: form.password.value });
        form.replaceChildren(show("Check your email for a verification link, then sign in.", true), el("a", { class: "button", href: `${base}/login`, text: "Sign in" }));
      });
    });
    page(
      el("h1", { text: "Create account" }),
      form,
      ...withOAuth(),
      el("nav", {}, el("a", { href: `${base}/login`, text: "Already have an account?" })),
    );
    return;
  }

  if (route === "/account") {
    page(el("h1", { text: "Account" }), el("p", { class: "muted", text: "Checking session…" }));
    request("/me").then((user) => {
      const logout = el("button", { class: "secondary", text: "Sign out" });
      logout.addEventListener("click", () => submit(logout, el("div"), async () => { await request("/logout", {}); navigate("/login"); }));
      page(
        el("h1", { text: "Account" }),
        el("p", { text: user.email }),
        el("p", { class: "muted", text: user.emailVerified ? "Email verified" : "Email not verified" }),
        el("p", { class: "muted", text: `Roles: ${(user.roles || []).join(", ") || "none"}` }),
        ...(passkeys
          ? [
              (() => {
                const button = el("button", { class: "secondary", type: "button", text: "Register a passkey" });
                const status = show("");
                button.addEventListener("click", () => {
                  status.textContent = "";
                  submit(button, status, async () => {
                    await passkeyRegister();
                    status.textContent = "Passkey registered.";
                    status.className = "ok";
                  });
                });
                return el("div", {}, button, status);
              })(),
            ]
          : []),
        logout,
      );
    }).catch(() => page(el("h1", { text: "Account" }), el("p", { class: "muted", text: "You are not signed in." }), el("a", { class: "button", href: `${base}/login`, text: "Sign in" })));
    return;
  }

  if (route === "/verify-email") {
    const token = params.get("token") || "";
    if (!token) {
      page(el("h1", { text: "Verify email" }), el("p", { class: "error", text: "Missing verification token." }), el("a", { href: `${base}/login`, text: "Sign in" }));
      return;
    }
    request("/verify-email", { token }).then(() => {
      page(el("h1", { text: "Email verified" }), show("Your email address is verified.", true), el("a", { class: "button", href: `${base}/login`, text: "Sign in" }));
    }).catch((failure) => page(el("h1", { text: "Verify email" }), show(failure.message), el("a", { href: `${base}/login`, text: "Sign in" })));
    return;
  }

  if (route === "/password/forgot") {
    const form = el("form", {});
    const button = el("button", { type: "submit", text: "Send reset link" });
    const errorNode = show("");
    form.append(...field("Email", "email", "email"), button, errorNode);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      errorNode.textContent = "";
      submit(button, form, async () => {
        await request("/password/forgot", { email: form.email.value });
        form.replaceChildren(show("If that account exists, a reset link has been sent.", true), el("a", { class: "button", href: `${base}/login`, text: "Sign in" }));
      });
    });
    page(el("h1", { text: "Reset password" }), form, el("nav", {}, el("a", { href: `${base}/login`, text: "Back to sign in" })));
    return;
  }

  if (route === "/password/reset") {
    const token = params.get("token") || "";
    const form = el("form", {});
    const button = el("button", { type: "submit", text: "Set password" });
    const errorNode = show("");
    form.append(...field("New password", "password", "new_password"), button, errorNode);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      errorNode.textContent = "";
      submit(button, form, async () => {
        if (!token) throw new Error("Missing reset token.");
        await request("/password/reset", { token, new_password: form.new_password.value });
        form.replaceChildren(show("Password updated. You can sign in now.", true), el("a", { class: "button", href: `${base}/login`, text: "Sign in" }));
      });
    });
    page(el("h1", { text: "Reset password" }), form, el("nav", {}, el("a", { href: `${base}/login`, text: "Back to sign in" })));
    return;
  }

  if (route === "/magic-link") {
    const token = params.get("token");
    if (token) {
      request("/magic-link/consume", { token }).then(() => navigate("/account")).catch((failure) => page(el("h1", { text: "Magic link" }), show(failure.message), el("a", { href: `${base}/login`, text: "Sign in" })));
      return;
    }
    const form = el("form", {});
    const button = el("button", { type: "submit", text: "Email magic link" });
    const errorNode = show("");
    form.append(...field("Email", "email", "email"), button, errorNode);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      errorNode.textContent = "";
      submit(button, form, async () => {
        await request("/magic-link", { email: form.email.value });
        form.replaceChildren(show("If that account exists, a magic link has been sent.", true), el("a", { class: "button", href: `${base}/login`, text: "Sign in" }));
      });
    });
    page(el("h1", { text: "Magic link" }), form, el("nav", {}, el("a", { href: `${base}/login`, text: "Back to sign in" })));
    return;
  }

  page(el("h1", { text: "Not found" }), el("p", { class: "muted", text: "That account page does not exist." }), el("a", { href: `${base}/`, text: "Account home" }));
})();
