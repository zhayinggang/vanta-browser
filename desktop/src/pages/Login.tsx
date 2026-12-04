import { DesktopConnections } from "../components/DesktopConnections";
import { useState } from "react";
import type { FormEvent } from "react";
import type { LoginInput } from "../ipc";

interface Props {
  busy: boolean;
  onLogin(input: LoginInput): Promise<boolean>;
  onOtp(target: string): Promise<boolean>;
  onNotify(message: string): void;
}

export function Login({ busy, onLogin, onOtp, onNotify }: Props) {
  const [mode, setMode] = useState<"login" | "register">("login");
  const [method, setMethod] = useState<"password" | "otp">("password");
  const [account, setAccount] = useState("");
  const [secret, setSecret] = useState("");
  const [sent, setSent] = useState(false);

  async function submitLogin(event: FormEvent) {
    event.preventDefault();
    const success = await onLogin(
      method === "password"
        ? { method, account: account.trim(), password: secret }
        : { method, target: account.trim(), code: secret }
    );
    if (success) setSecret("");
  }

  function submitRegister(event: FormEvent) {
    event.preventDefault();
    onNotify("注册接口将在 Phase 1 (T-101) 接入自建后台认证服务。");
  }

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">{mode === "login" ? "登录 Vexel" : "注册自建账号"}</h1>
          <p className="page-desc">
            直连自建后台认证中心，访问指纹环境与账号级云端书签栏。
          </p>
        </div>
        <div className="segmented" role="group" aria-label="认证模式">
          <button
            type="button"
            className="seg-btn"
            aria-pressed={mode === "login"}
            onClick={() => setMode("login")}
          >
            登录
          </button>
          <button
            type="button"
            className="seg-btn"
            aria-pressed={mode === "register"}
            onClick={() => setMode("register")}
          >
            注册
          </button>
        </div>
      </div>

      {window.vanta?.getDesktopSettings && <DesktopConnections />}

      {mode === "login" ? (
        <section className="card login-wrap" aria-labelledby="login-title">
          <h2 id="login-title" className="card-title">账号认证</h2>
          <p className="subtle-text">双令牌经系统凭据库（DPAPI / Keychain）加密持久化。</p>

          <div className="segmented segmented-full" role="group" aria-label="登录方式">
            {(["password", "otp"] as const).map(m => (
              <button
                key={m}
                type="button"
                className="seg-btn"
                disabled={busy}
                aria-pressed={method === m}
                onClick={() => {
                  setMethod(m);
                  setSecret("");
                  setSent(false);
                }}
              >
                {m === "password" ? "密码登录" : "验证码登录"}
              </button>
            ))}
          </div>

          <form className="login-form" onSubmit={submitLogin}>
            <div className="field">
              <label htmlFor="account">邮箱或手机号</label>
              <input
                id="account"
                className="input"
                autoComplete="username"
                value={account}
                maxLength={320}
                required
                onChange={e => {
                  setAccount(e.target.value);
                  setSent(false);
                }}
              />
            </div>

            <div className="field">
              <label htmlFor="secret">{method === "password" ? "密码" : "六位验证码"}</label>
              <div className="inline-input">
                <input
                  id="secret"
                  className="input"
                  type={method === "password" ? "password" : "text"}
                  autoComplete={method === "password" ? "current-password" : "one-time-code"}
                  inputMode={method === "otp" ? "numeric" : "text"}
                  pattern={method === "otp" ? "[0-9]{6}" : undefined}
                  maxLength={method === "otp" ? 6 : 4096}
                  required
                  value={secret}
                  onChange={e => setSecret(e.target.value)}
                />
                {method === "otp" && (
                  <button
                    className="btn btn-subtle"
                    type="button"
                    disabled={busy || !account.trim()}
                    onClick={async () => setSent(await onOtp(account.trim()))}
                  >
                    {sent ? "重新发送" : "发送验证码"}
                  </button>
                )}
              </div>
            </div>

            {sent && <p className="subtle-text" role="status">验证码已发送。</p>}

            <button
              className="btn btn-primary btn-full"
              disabled={busy || !account.trim()}
            >
              {busy ? "处理中…" : "登录"}
            </button>

            <button type="button" className="btn btn-subtle btn-full" disabled>
              OAuth 2.0 / 企业 SSO（预留扩展）
            </button>
          </form>
        </section>
      ) : (
        <section className="card login-wrap" aria-labelledby="reg-title">
          <h2 id="reg-title" className="card-title">创建新账号</h2>
          <p className="subtle-text">事务创建唯一邮箱/手机号账号，密码使用 Argon2id 哈希存储。</p>
          <form className="login-form" onSubmit={submitRegister}>
            <div className="field">
              <label htmlFor="reg-account">邮箱或手机号</label>
              <input id="reg-account" className="input" placeholder="name@company.com" required />
            </div>
            <div className="field">
              <label htmlFor="reg-otp">一次性验证码</label>
              <div className="inline-input">
                <input id="reg-otp" className="input" placeholder="6 位数字" maxLength={6} required />
                <button
                  type="button"
                  className="btn btn-subtle"
                  onClick={() => onNotify("验证码通道随 T-102 启用。")}
                >
                  获取验证码
                </button>
              </div>
            </div>
            <div className="field">
              <label htmlFor="reg-pass">设置密码（至少 10 位）</label>
              <input id="reg-pass" className="input" type="password" minLength={10} required />
            </div>
            <button type="submit" className="btn btn-primary btn-full">
              注册并登录
            </button>
          </form>
        </section>
      )}
    </div>
  );
}
