import "./style.css";

const status = document.querySelector<HTMLParagraphElement>("#status");

async function load(): Promise<void> {
  if (!status) return;
  try {
    const response = await fetch("/api/status");
    const body = (await response.json()) as { status: string };
    status.textContent = `API status: ${body.status}`;
  } catch (error) {
    status.textContent = `API unavailable: ${String(error)}`;
  }
}

void load();
