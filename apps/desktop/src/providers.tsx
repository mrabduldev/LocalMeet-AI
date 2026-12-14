import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

function ProviderRow({ provider, name }: { provider: "openai" | "gemini"; name: string }) {
  const [saved, setSaved] = useState<boolean>();
  const storageKey = "summaryModel." + provider;
  const [model, setModel] = useState(localStorage.getItem(storageKey) || "");
  const [choices, setChoices] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    invoke<boolean>("provider_configured", { provider })
      .then(value => { if (active) setSaved(value); })
      .catch(reason => { if (active) setError(String(reason)); });
    return () => { active = false; };
  }, [provider]);

  async function run(action: "save" | "remove" | "check", input?: HTMLInputElement) {
    setBusy(true);
    setError("");
    setMessage("");
    try {
      if (action === "save" && input) {
        const key = input.value;
        input.value = "";
        await invoke("save_provider_key", { provider, key });
        setSaved(true);
        setMessage("Saved in Keychain. Access has not been checked.");
      } else if (action === "remove") {
        await invoke("remove_provider_key", { provider });
        localStorage.removeItem(storageKey);
        setChoices([]);
        setModel("");
        setSaved(false);
        setMessage("Key removed from this Mac. Revoke it separately in your provider account.");
      } else if (action === "check") {
        const names = await invoke<string[]>("check_provider_access", { provider });
        setChoices(names);
        setMessage(names.length + " text models listed. Summary support varies by model.");
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  return <section className="grouped-row" aria-label={name}>
    <div className="label">
      <strong>{name}</strong>
      <span role="status">{busy ? "Working…" : message || (saved === undefined ? "" : saved ? "Key saved" : "No key saved")}</span>
      {saved && <select className="select" aria-label={name + " summary model"} value={model} disabled={busy}
        onChange={event => {
          const value = event.target.value;
          if (value) localStorage.setItem(storageKey, value);
          else localStorage.removeItem(storageKey);
          setModel(value);
        }}>
        <option value="">Default · {provider === "gemini" ? "Gemini 3.1 Flash-Lite" : "GPT-4.1 mini"}</option>
        {model && !choices.includes(model) && <option value={model}>{model}{choices.length ? " · unavailable" : ""}</option>}
        {choices.map(id => <option key={id} value={id}>{id}</option>)}
      </select>}
      {error && <span role="alert">{error}</span>}
    </div>
    {saved === true && <>
      <button className="btn" disabled={busy} onClick={() => void run("check")}>{choices.length ? "Refresh models" : "Load models"}</button>
      <button className="btn danger" disabled={busy} onClick={() => void run("remove")}>Remove key</button>
    </>}
    {saved === false && <form onSubmit={event => {
      event.preventDefault();
      void run("save", event.currentTarget.elements.namedItem("credential") as HTMLInputElement);
    }}>
      <input className="text-input" aria-label={name + " API key"} name="credential" placeholder="API key"
        type="password" autoComplete="off" required maxLength={1024} disabled={busy} />{" "}
      <button className="btn accent" disabled={busy}>Save key</button>
    </form>}
  </section>;
}

export function Providers() {
  const [preference, setPreference] = useState(localStorage.getItem("summaryPreference") || "local");
  return <div>
    <h2>AI providers</h2>
    <p className="muted">Transcription stays local. Cloud summaries require your approval each time. Save an optional API key in macOS Keychain.
      Load models sends the key to the selected provider to request its model list. No meeting content is included.</p>
    <div className="grouped">
      <label className="grouped-row">
        <span className="label">Default summary provider</span>
        <select className="select" value={preference} onChange={event => {
          localStorage.setItem("summaryPreference", event.target.value);
          setPreference(event.target.value);
        }}>
          <option value="local">Local AI</option>
          <option value="ask">Ask every time</option>
          <option value="gemini">Prefer Gemini</option>
          <option value="openai">Prefer OpenAI</option>
        </select>
      </label>
      <ProviderRow provider="openai" name="OpenAI" />
      <ProviderRow provider="gemini" name="Google Gemini" />
    </div>
  </div>;
}
