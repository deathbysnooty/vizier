// The canvas holds a transparent ink layer. The paper sits behind it while
// drawing and is added to the PNG when the gift is saved.
(() => {
  "use strict";

  const byId = id => document.getElementById(id);
  const canvas = byId("drawing");
  const ink = canvas.getContext("2d");
  const controls = byId("controls");
  const note = byId("note");
  const gallery = byId("gallery");
  const color = byId("color");
  const palette = byId("palette");
  const status = byId("status");
  const url = location.pathname;
  let draftKey = `santa-draft:${url}`;
  const historyLimit = 31;
  const white = "#ffffff";
  const requestOptions = { credentials: "omit", cache: "no-store" };
  const colours = [
    ["Ink", "#202b25"], ["Slate", "#657275"], ["White", white], ["Cream", "#f7e5bf"],
    ["Brick", "#9f3039"], ["Cherry", "#dc4347"], ["Rose", "#f79ca6"], ["Orange", "#eb7d31"],
    ["Gold", "#efbf46"], ["Umber", "#88533b"], ["Pine", "#1f674a"], ["Mint", "#76b98f"],
    ["Sky", "#6dbbdb"], ["Blue", "#314aa1"], ["Purple", "#71529b"], ["Plum", "#a64e82"],
  ];
  const history = [];
  let index = -1;
  let paper = white;
  let erasing = false;
  let pointer = null;
  let previous;
  let due = "";
  let editable = false;
  let spliced = false;
  let busy = false;
  let practice = false;
  let draftTimer;
  let draftPending = false;
  let draftWarning = false;
  let baseUpdated = 0;

  function message(words, kind = "") {
    status.textContent = words;
    status.dataset.kind = kind;
  }

  function updateControls() {
    controls.disabled = !editable || busy;
    canvas.setAttribute("aria-disabled", String(!editable || busy));
    byId("undo").disabled = index <= 0;
    byId("redo").disabled = index >= history.length - 1;
  }

  function choose(newColor) {
    color.value = newColor;
    setEraser(false);
    for (const swatch of palette.children) {
      swatch.setAttribute("aria-pressed", String(swatch.dataset.color === newColor));
    }
  }

  function setEraser(yes) {
    erasing = yes;
    byId("brush").setAttribute("aria-pressed", String(!yes));
    byId("erase").setAttribute("aria-pressed", String(yes));
  }

  for (const [name, hex] of colours) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "swatch";
    button.title = name;
    button.setAttribute("aria-label", name);
    button.dataset.color = hex;
    button.style.setProperty("--swatch", hex);
    button.addEventListener("click", () => choose(hex));
    palette.append(button);
  }
  choose(colours[0][1]);

  function setPaper(value) {
    paper = value;
    canvas.style.backgroundColor = value;
  }

  function point(event) {
    const rect = canvas.getBoundingClientRect();
    return {
      x: (event.clientX - rect.left) * canvas.width / rect.width,
      y: (event.clientY - rect.top) * canvas.height / rect.height,
    };
  }

  function stroke(start, end) {
    const size = Number(byId("size").value);
    ink.globalCompositeOperation = erasing ? "destination-out" : "source-over";
    ink.fillStyle = color.value;
    ink.strokeStyle = color.value;
    ink.lineWidth = size;
    ink.lineCap = "round";
    ink.lineJoin = "round";
    ink.beginPath();
    if (start.x === end.x && start.y === end.y) {
      ink.arc(end.x, end.y, size / 2, 0, 2 * Math.PI);
      ink.fill();
    } else {
      ink.moveTo(start.x, start.y);
      ink.lineTo(end.x, end.y);
      ink.stroke();
    }
    ink.globalCompositeOperation = "source-over";
  }

  canvas.addEventListener("pointerdown", event => {
    if (!editable || busy || pointer !== null || event.button !== 0) return;
    event.preventDefault();
    pointer = event.pointerId;
    canvas.setPointerCapture(pointer);
    previous = point(event);
    stroke(previous, previous);
  });
  canvas.addEventListener("pointermove", event => {
    if (pointer !== event.pointerId) return;
    const samples = event.getCoalescedEvents?.();
    for (const sample of samples?.length ? samples : [event]) {
      const next = point(sample);
      stroke(previous, next);
      previous = next;
    }
  });
  function finishStroke(event) {
    if (pointer !== event.pointerId) return;
    if (event.type === "pointerup") stroke(previous, point(event));
    pointer = null;
    remember();
  }
  for (const event of ["pointerup", "pointercancel", "lostpointercapture"]) {
    canvas.addEventListener(event, finishStroke);
  }

  function pngBlob(surface) {
    return new Promise(resolve => surface.toBlob(resolve, "image/png"));
  }

  function remember(changed = true) {
    history.splice(index + 1);
    history.push({ paper, image: pngBlob(canvas) });
    if (history.length > historyLimit) history.shift();
    index = history.length - 1;
    updateControls();
    if (changed) queueDraft();
  }

  async function loadImage(source) {
    const objectUrl = source instanceof Blob ? URL.createObjectURL(source) : null;
    const image = new Image();
    image.src = objectUrl || source;
    try {
      await image.decode();
      return image;
    } finally {
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    }
  }

  async function moveHistory(step) {
    const next = index + step;
    if (!editable || busy || pointer !== null || next < 0 || next >= history.length) return;
    busy = true;
    updateControls();
    try {
      const frame = history[next];
      const image = await loadImage(await frame.image);
      ink.clearRect(0, 0, canvas.width, canvas.height);
      ink.drawImage(image, 0, 0);
      setPaper(frame.paper);
      index = next;
      queueDraft();
    } catch {
      message("That edit couldn't be restored.", "bad");
    } finally {
      busy = false;
      updateControls();
    }
  }

  byId("brush").addEventListener("click", () => setEraser(false));
  byId("erase").addEventListener("click", () => setEraser(true));
  color.addEventListener("input", () => choose(color.value));
  byId("fill").addEventListener("click", () => {
    if (pointer !== null || color.value === paper) return;
    setPaper(color.value);
    remember();
  });
  byId("undo").addEventListener("click", () => moveHistory(-1));
  byId("redo").addEventListener("click", () => moveHistory(1));
  byId("clear").addEventListener("click", () => {
    if (pointer !== null || !window.confirm("Clear the whole drawing?")) return;
    ink.clearRect(0, 0, canvas.width, canvas.height);
    setPaper(white);
    remember();
  });
  byId("picture").addEventListener("change", async event => {
    const picker = event.currentTarget;
    const file = picker.files[0];
    picker.value = "";
    if (!file || pointer !== null || !editable || busy) return;
    busy = true;
    updateControls();
    try {
      const image = await loadImage(file);
      const scale = Math.min(canvas.width / image.width, canvas.height / image.height);
      const w = image.width * scale;
      const h = image.height * scale;
      ink.drawImage(image, (canvas.width - w) / 2, (canvas.height - h) / 2, w, h);
      remember();
    } catch {
      message("That picture couldn't be opened. Try a PNG or a JPEG.", "bad");
    } finally {
      busy = false;
      updateControls();
    }
  });

  function queueDraft() {
    draftPending = true;
    clearTimeout(draftTimer);
    draftTimer = setTimeout(writeDraft, 650);
  }

  function writeDraft() {
    if (!draftPending && pointer === null) return;
    const draft = {
      paper,
      note: note.value,
      showOk: gallery.checked,
      baseUpdated,
      at: Date.now(),
    };
    try {
      draft.image = canvas.toDataURL("image/png");
      localStorage.setItem(draftKey, JSON.stringify(draft));
    } catch {
      try {
        draft.image = canvas.toDataURL("image/webp", 0.92);
        localStorage.setItem(draftKey, JSON.stringify(draft));
      } catch {
        if (!draftWarning) {
          message("This browser couldn't keep a draft. Save your gift to keep this drawing.", "bad");
          draftWarning = true;
        }
        return;
      }
    }
    draftPending = false;
  }

  function readDraft() {
    try {
      const draft = JSON.parse(localStorage.getItem(draftKey));
      if (typeof draft?.image === "string" && /^data:image\/(png|webp);base64,/.test(draft.image)
          && typeof draft.paper === "string" && /^#[\da-f]{6}$/i.test(draft.paper)) return draft;
    } catch {
      // Private browsing or a corrupt draft still allows a server save.
    }
    return null;
  }

  note.addEventListener("input", queueDraft);
  gallery.addEventListener("change", queueDraft);
  window.addEventListener("pagehide", writeDraft);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") writeDraft();
  });

  byId("save").addEventListener("click", async () => {
    if (!editable || busy || pointer !== null) return;
    busy = true;
    updateControls();
    message("Saving your gift…");
    try {
      const flat = document.createElement("canvas");
      flat.width = canvas.width;
      flat.height = canvas.height;
      const picture = flat.getContext("2d", { alpha: false });
      picture.fillStyle = paper;
      picture.fillRect(0, 0, flat.width, flat.height);
      picture.drawImage(canvas, 0, 0);
      const png = await pngBlob(flat);
      if (!png) throw new Error("The picture couldn't be made. Try saving again.");
      const form = new FormData();
      form.append("png", png, "gift.png");
      form.append("note", note.value);
      form.append("show_ok", String(gallery.checked));
      form.append("spliced", String(spliced));
      if (practice) {
        message("Practice page: nothing is saved here. Your real link comes after the draw.", "good");
        return;
      }
      const res = await fetch(`${url}/gift`, { ...requestOptions, method: "POST", body: form });
      if (res.status === 404 || res.status === 409) editable = false;
      const data = await res.json().catch(() => null);
      if (!res.ok) {
        const fallback = res.status === 404 ? "This gift link is no longer open." : "Your gift couldn't be saved. Try again.";
        throw new Error(data?.error || fallback);
      }
      baseUpdated = data.updated_at;
      draftPending = true;
      writeDraft();
      message(data.message, "good");
    } catch (err) {
      message(err.message || "Your gift couldn't be saved. Try again.", "bad");
    } finally {
      busy = false;
      updateControls();
    }
  });

  async function start() {
    try {
      const res = await fetch(`${url}/state`, requestOptions);
      if (!res.ok) {
        message(res.status === 404 ? "This gift link is no longer open." : "The drawing page couldn't be loaded. Try reloading.", "bad");
        return;
      }
      const data = await res.json();
      spliced = data.spliced;
      practice = data.practice === true;
      if (spliced) draftKey += ":spliced";
      byId("title").textContent = `For ${data.name}`;
      byId("likes").textContent = `They like: ${data.likes}`;
      byId("likes").hidden = !data.likes;
      due = data.due;
      byId("due").textContent = `Due ${due}`;
      byId("due").hidden = false;
      note.placeholder = `To ${data.name} from your Secret Santa`;
      baseUpdated = data.gift?.updated_at || 0;
      editable = data.editable;

      const draft = editable && readDraft();
      let restored = false;
      if (draft && (draft.baseUpdated === baseUpdated || draft.at > baseUpdated * 1000)) {
        try {
          const image = await loadImage(draft.image);
          ink.drawImage(image, 0, 0);
          setPaper(draft.paper);
          note.value = draft.note || "";
          gallery.checked = draft.showOk !== false;
          restored = true;
          message("Draft restored from this browser.", "good");
        } catch {
          // A damaged draft can still fall back to the server copy.
        }
      }
      if (!restored && data.gift) {
        const saved = await fetch(`${url}/gift`, requestOptions);
        if (!saved.ok) throw new Error("Your saved drawing couldn't be loaded. Try reloading.");
        const image = await loadImage(await saved.blob());
        ink.drawImage(image, 0, 0);
        note.value = data.gift.note;
        gallery.checked = data.gift.show_ok;
        message(editable ? `Saved ✓ — you can keep editing until ${due}` : "Your saved drawing.");
      } else if (!restored) {
        message("");
      }
      if (!editable) message(data.closed || "Drawings are closed.");
      remember(false);
      byId("studio").hidden = false;
    } catch (err) {
      message(err.message || "The drawing page couldn't be loaded. Try reloading.", "bad");
    }
  }

  start();
})();
