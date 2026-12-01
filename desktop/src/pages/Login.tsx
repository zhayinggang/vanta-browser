import { useState } from "react";
import type { FormEvent } from "react";
import type { LoginInput } from "../ipc";

interface Props {
  busy: boolean;
  onLogin(input: LoginInput): Promise<boolean>;
  onOtp(target: string): Promise<boolean>;
}
export function Login({ busy, onLogin, onOtp }: Props) {
  const [method, setMethod] = useState<"password" | "otp">("password");
  const [account, setAccount] = useState("");
  const [secret, setSecret] = useState("");
  const [sent, setSent] = useState(false);
  async function submit(event: FormEvent) {
    event.preventDefault();
    const success = await onLogin(method === "password"
      ? { method, account: account.trim(), password: secret }
      : { method, target: account.trim(), code: secret });
    if (success) setSecret("");
  }
  return <section className="login panel" aria-labelledby="login-title">
    <h2 id="login-title">登录 Vanta</h2>
    <p className="muted">使用自建账号访问环境和书签栏。</p>
    <div className="method" role="group" aria-label="登录方式">
      {(["password", "otp"] as const).map(m => <button key={m} type="button" disabled={busy}
        aria-pressed={method === m} onClick={() => { setMethod(m); setSecret(""); setSent(false); }}>
        {m === "password" ? "密码登录" : "验证码登录"}</button>)}
    </div>
    <form onSubmit={submit}>
      <label htmlFor="account">邮箱或手机号</label>
      <input id="account" autoComplete="username" value={account} maxLength={320} required
        onChange={e => { setAccount(e.target.value); setSent(false); }} />
      <label htmlFor="secret">{method === "password" ? "密码" : "六位验证码"}</label>
      <input id="secret" type={method === "password" ? "password" : "text"}
        autoComplete={method === "password" ? "current-password" : "one-time-code"}
        inputMode={method === "otp" ? "numeric" : "text"} pattern={method === "otp" ? "[0-9]{6}" : undefined}
        maxLength={method === "otp" ? 6 : 4096} required value={secret} onChange={e => setSecret(e.target.value)} />
      {method === "otp" && <button className="secondary" type="button" disabled={busy || !account.trim()}
        onClick={async () => setSent(await onOtp(account.trim()))}>{sent ? "重新发送验证码" : "发送验证码"}</button>}
      {sent && <p className="muted" role="status">验证码已发送。</p>}
      <button className="primary" disabled={busy || !account.trim()}>{busy ? "处理中…" : "登录"}</button>
    </form>
  </section>;
}
