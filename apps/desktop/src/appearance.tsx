import { Monitor, Moon, Sun } from "lucide-react";
import { useState } from "react";

const choices = [
  { name: "System", icon: Monitor },
  { name: "White", icon: Sun },
  { name: "Dark", icon: Moon },
] as const;
type Appearance = typeof choices[number]["name"];
const storageKey = "localmeet.appearance";
const scheme = { System: "light dark", White: "light", Dark: "dark" };
const saved = localStorage.getItem(storageKey);
const initial = choices.find(choice => choice.name === saved)?.name ?? "System";
document.documentElement.style.colorScheme = scheme[initial];

export function AppearancePicker() {
  const [selected, setSelected] = useState<Appearance>(initial);

  function select(name: Appearance) {
    document.documentElement.style.colorScheme = scheme[name];
    localStorage.setItem(storageKey, name);
    setSelected(name);
  }

  return <div className="appearance" role="group" aria-label="Appearance">
    {choices.map(({ name, icon: Icon }) =>
      <button key={name} type="button" aria-pressed={selected === name}
        title={name === "System" ? "Follow macOS appearance" : name + " theme"}
        onClick={() => select(name)}>
        <Icon size={14} aria-hidden="true" />{name}
      </button>)}
  </div>;
}
