// The canvas holds a transparent ink layer. The paper sits behind it while
// drawing and is added to the PNG when it is saved.
(() => {
  "use strict";

  const byId = id => document.getElementById(id);
  const art = document.body.dataset.canvas === "art";
  const canvas = byId("drawing");
  const ink = canvas.getContext("2d");
  const shapePreview = byId("shape-preview")?.getContext("2d");
  const floatingOverlay = byId("floating-overlay");
  const floatingPreview = floatingOverlay.getContext("2d");
  const floatingTools = byId("floating-tools");
  const photoPicker = byId("picture");
  const photoPickerLabel = photoPicker.closest("label");
  const itemNotice = byId("item-notice");
  const floatingForward = byId("floating-forward");
  const floatingBack = byId("floating-back");
  const floatingDelete = byId("floating-delete");
  const floatingBehind = byId("floating-behind");
  const controls = byId("controls");
  const drawingTools = byId("drawing-tools");
  const textAdd = byId("text-add");
  const textEdit = byId("text-edit");
  const textEditor = byId("text-editor");
  const textWords = byId("text-words");
  const textFont = byId("text-font");
  const textBold = byId("text-bold");
  const textOutline = byId("text-outline");
  const colourControls = byId("colour-controls");
  const note = byId("note");
  const gif = byId("gif");
  const gallery = byId("gallery");
  // On/off buttons that behave like checkboxes (.checked plus a "change" event).
  const shapeFill = byId("shape-fill");
  for (const el of [textBold, textOutline, shapeFill, gallery]) {
    if (!(el instanceof HTMLButtonElement)) continue;
    Object.defineProperty(el, "checked", {
      get: () => el.getAttribute("aria-pressed") === "true",
      set: on => el.setAttribute("aria-pressed", String(Boolean(on))),
    });
    el.addEventListener("click", () => {
      el.checked = !el.checked;
      el.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  const color = byId("color");
  const palette = byId("palette");
  const status = byId("status");
  const url = location.pathname;
  let draftKey = `${art ? "art" : "santa"}-draft:${url}`;
  const historyLimit = 31;
  const itemLimit = 20;
  const itemLimitMessage = "You can edit 20 photos and text items at a time. Place them to add more.";
  const gifError = "Only Tenor or Giphy links work here.";
  const handleRadius = 18; // CSS pixels, regardless of how the board is scaled.
  const white = "#ffffff";
  const requestOptions = { credentials: "omit", cache: "no-store" };
  const colours = [
    ["Ink", "#202b25"], ["Slate", "#657275"], ["White", white], ["Cream", "#f7e5bf"],
    ["Brick", "#9f3039"], ["Cherry", "#dc4347"], ["Rose", "#f79ca6"], ["Orange", "#eb7d31"],
    ["Gold", "#efbf46"], ["Umber", "#88533b"], ["Pine", "#1f674a"], ["Mint", "#76b98f"],
    ["Sky", "#6dbbdb"], ["Blue", "#314aa1"], ["Purple", "#71529b"], ["Plum", "#a64e82"],
  ];
  const fonts = {
    sans: 'system-ui, -apple-system, "Segoe UI", sans-serif',
    serif: 'Georgia, "Times New Roman", serif',
    handwriting: '"Segoe Print", "Bradley Hand", "Comic Sans MS", cursive',
    monospace: 'Consolas, "Liberation Mono", monospace',
  };
  const lineHeight = 1.2;
  const toolButtons = Array.from(document.querySelectorAll("[data-tool]"));
  if (!toolButtons.length) toolButtons.push(byId("brush"), byId("erase"));
  const lineStyles = Array.from(document.querySelectorAll("[data-line-style]"));
  const lineTools = new Set(["line", "arrow", "double-arrow", "curve"]);
  const shapeTools = new Set(["rectangle", "rounded-box", "circle", "triangle", "diamond", "star", "heart", "speech-bubble"]);
  const history = [];
  const items = [];
  const floatingPointers = new Map();
  let selectedItem = null;
  let textDraft = null;
  let brushColor = colours[0][1];
  let floatingGesture = null;
  let floatingFrame = null;
  let index = -1;
  let paper = white;
  let tool = "brush";
  let lineStyle = "solid";
  let shapeDrag = null;
  let pointer = null;
  let previous;
  let due = "";
  let editable = false;
  let loaded = false;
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

  function showItemNotice(words) {
    itemNotice.textContent = words;
    itemNotice.hidden = !editable || !words;
  }

  function updateControls() {
    if (!editable && textDraft) closeTextEditor();
    const showItems = editable && items.length > 0;
    const editingText = textDraft !== null;
    const locked = !editable || busy || editingText;
    controls.disabled = !editable || busy;
    drawingTools.disabled = editingText;
    canvas.setAttribute("aria-disabled", String(locked || showItems));
    byId("undo").disabled = index <= 0;
    byId("redo").disabled = index >= history.length - 1;

    // Before the page has loaded these stay visible (the fieldset disables them),
    // so nothing pops into view afterwards: link scanners read that as a fake gate.
    photoPickerLabel.hidden = loaded && !editable;
    textAdd.hidden = loaded && !editable;
    textEdit.hidden = selectedItem?.type !== "text";
    textEdit.disabled = editingText;
    if (!art) byId("gif-box").hidden = loaded && !editable && !gif.value;
    if (!editable) itemNotice.hidden = true;
    floatingOverlay.hidden = floatingTools.hidden = !showItems;
    floatingOverlay.setAttribute("aria-disabled", String(locked));
    floatingForward.disabled = editingText || itemNeighbor(1) < 0;
    floatingBack.disabled = editingText || itemNeighbor(-1) < 0;
    floatingDelete.disabled = floatingBehind.disabled = editingText || !selectedItem;
    floatingBehind.setAttribute("aria-pressed", String(selectedItem?.behind === true));
    if (locked || showItems) cancelShape();
    if (locked || !showItems) cancelFloatingGesture();
    if (showItems) scheduleFloatingPreview();
  }

  function choose(newColor) {
    if (textDraft) {
      textDraft.color = newColor;
    } else {
      brushColor = newColor;
      if (tool === "erase") selectTool("brush");
    }
    syncPalette(newColor);
    if (shapeDrag) refreshShape();
  }

  function syncPalette(value) {
    color.value = value;
    for (const swatch of palette.children) {
      swatch.setAttribute("aria-pressed", String(swatch.dataset.color === value));
    }
  }

  function selectTool(selected) {
    if (selected !== tool) cancelShape();
    tool = selected;
    for (const button of toolButtons) {
      button.setAttribute("aria-pressed", String((button.dataset.tool || button.id) === tool));
    }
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
    ink.globalCompositeOperation = tool === "erase" ? "destination-out" : "source-over";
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

  function isGeometry() {
    return tool !== "brush" && tool !== "erase";
  }

  function geometryEnds(start, end, tap, shift) {
    const size = Number(byId("size").value);
    const margin = size / 2 + 2;
    const right = canvas.width - margin;
    const bottom = canvas.height - margin;
    if (tap) {
      const halfWidth = 125;
      const halfHeight = lineTools.has(tool) ? 0 : shift ? halfWidth : 90;
      let verticalRoom = halfHeight;
      if (tool === "arrow" || tool === "double-arrow") verticalRoom = Math.min(87.5, Math.max(24, size * 3)) * 0.55;
      if (tool === "curve") verticalRoom = halfWidth / 2;
      const x = clamp(start.x, margin + halfWidth, right - halfWidth);
      const y = clamp(start.y, margin + verticalRoom, bottom - verticalRoom);
      return [[x - halfWidth, y - halfHeight], [x + halfWidth, y + halfHeight]];
    }
    const x = clamp(start.x, margin, right);
    const y = clamp(start.y, margin, bottom);
    let dx = clamp(end.x, margin, right) - x;
    let dy = clamp(end.y, margin, bottom) - y;
    if (!shift) return [[x, y], [x + dx, y + dy]];

    let distance;
    if (lineTools.has(tool)) {
      distance = Math.hypot(dx, dy);
      const step = Math.PI / 4;
      const angle = Math.round(Math.atan2(dy, dx) / step) * step;
      dx = Math.round(Math.cos(angle) * 1e6) / 1e6;
      dy = Math.round(Math.sin(angle) * 1e6) / 1e6;
    } else {
      distance = Math.max(Math.abs(dx), Math.abs(dy));
      dx = Math.sign(dx) || (x < canvas.width / 2 ? 1 : -1);
      dy = Math.sign(dy) || (y < canvas.height / 2 ? 1 : -1);
    }
    if (dx) distance = Math.min(distance, (dx > 0 ? right - x : margin - x) / dx);
    if (dy) distance = Math.min(distance, (dy > 0 ? bottom - y : margin - y) / dy);
    return [[x, y], [x + dx * distance, y + dy * distance]];
  }

  function pathThrough(surface, [first, ...rest], closed = false) {
    surface.moveTo(...first);
    for (const vertex of rest) surface.lineTo(...vertex);
    if (closed) surface.closePath();
  }

  function arrowHead(surface, from, to) {
    const dx = to[0] - from[0];
    const dy = to[1] - from[1];
    const length = Math.hypot(dx, dy);
    if (!length) return;
    const head = Math.min(length * 0.35, Math.max(24, surface.lineWidth * 3));
    const x = dx * head / length;
    const y = dy * head / length;
    surface.save();
    surface.setLineDash([]);
    surface.beginPath();
    pathThrough(surface, [
      [to[0] - x - y * 0.55, to[1] - y + x * 0.55],
      to,
      [to[0] - x + y * 0.55, to[1] - y - x * 0.55],
    ]);
    surface.stroke();
    surface.restore();
  }

  function ellipse(surface, x, y, width, height) {
    surface.moveTo(x + width / 2, y);
    surface.ellipse(x, y, width / 2, height / 2, 0, 0, 2 * Math.PI);
    surface.closePath();
  }

  function drawShape(surface, x, y, width, height) {
    const right = x + width;
    const bottom = y + height;
    const cx = x + width / 2;
    const cy = y + height / 2;
    const radius = Math.min(width, height) / 5;
    surface.beginPath();
    switch (tool) {
      case "rectangle":
        surface.rect(x, y, width, height);
        break;
      case "rounded-box":
        surface.roundRect(x, y, width, height, radius);
        break;
      case "circle":
        ellipse(surface, cx, cy, width, height);
        break;
      case "triangle":
        pathThrough(surface, [[cx, y], [right, bottom], [x, bottom]], true);
        break;
      case "diamond":
        pathThrough(surface, [[cx, y], [right, cy], [cx, bottom], [x, cy]], true);
        break;
      case "star": {
        const vertices = Array.from({ length: 10 }, (_, index) => {
          const angle = index * Math.PI / 5 - Math.PI / 2;
          const length = index % 2 ? 0.43 : 1;
          return [cx + Math.cos(angle) * width / 2 * length, cy + Math.sin(angle) * height / 2 * length];
        });
        pathThrough(surface, vertices, true);
        break;
      }
      case "heart":
        surface.moveTo(cx, y + height * 0.27);
        surface.bezierCurveTo(x, y - height * 0.37, x - width * 0.33, cy, cx, bottom);
        surface.bezierCurveTo(right + width * 0.33, cy, right, y - height * 0.37, cx, y + height * 0.27);
        surface.closePath();
        break;
      case "speech-bubble": {
        const base = y + height * 0.75;
        surface.moveTo(x + radius, y);
        surface.arcTo(right, y, right, base, radius);
        surface.arcTo(right, base, x, base, radius);
        surface.lineTo(cx, base);
        surface.lineTo(x + width * 0.24, bottom);
        surface.lineTo(x + width * 0.31, base);
        surface.arcTo(x, base, x, y, radius);
        surface.arcTo(x, y, right, y, radius);
        surface.closePath();
        break;
      }
    }
    if (shapeFill?.checked) {
      surface.save();
      surface.globalAlpha = 0.22;
      surface.fill();
      surface.restore();
    }
    surface.stroke();
  }

  function drawDiagram(surface, x, y, width, height) {
    // Diagram coordinates are fractions of the dragged box; stroke widths stay in canvas pixels.
    const position = ([px, py]) => [x + px * width, y + py * height];
    const line = (...points) => pathThrough(surface, points.map(position));
    const box = (px, py, w, h) => surface.rect(x + px * width, y + py * height, w * width, h * height);
    const oval = (px, py, w, h) => ellipse(surface, x + px * width, y + py * height, w * width, h * height);
    const heads = [];
    const arrow = (from, to) => {
      line(from, to);
      heads.push([position(from), position(to)]);
    };
    surface.beginPath();
    switch (tool) {
      case "grid":
      case "table": {
        box(0, 0, 1, 1);
        const count = tool === "grid" ? 5 : 3;
        for (let column = 1; column < count; column++) line([column / count, 0], [column / count, 1]);
        for (let row = 1; row < 5; row++) line([0, row / 5], [1, row / 5]);
        if (tool === "table") line([0, 0.24], [1, 0.24]);
        break;
      }
      case "graph-axes":
        arrow([0, 0.65], [1, 0.65]);
        arrow([0.35, 1], [0.35, 0]);
        for (const tick of [0.15, 0.55, 0.75]) {
          line([tick, 0.61], [tick, 0.69]);
          line([0.31, 1 - tick], [0.39, 1 - tick]);
        }
        break;
      case "flowchart":
        box(0.23, 0, 0.54, 0.2);
        pathThrough(surface, [[0.5, 0.32], [0.85, 0.5], [0.5, 0.68], [0.15, 0.5]].map(position), true);
        box(0.23, 0.8, 0.54, 0.2);
        arrow([0.5, 0.2], [0.5, 0.32]);
        arrow([0.5, 0.68], [0.5, 0.8]);
        break;
      case "mind-map":
        oval(0.5, 0.5, 0.32, 0.32);
        for (const side of [-1, 1]) {
          for (const level of [-1, 1]) {
            line([0.5 + side * 0.125, 0.5 + level * 0.1], [0.5 + side * 0.25, 0.5 + level * 0.33]);
            oval(0.5 + side * 0.375, 0.5 + level * 0.33, 0.25, 0.32);
          }
        }
        break;
      case "venn":
        oval(0.31, 0.5, 0.62, 1);
        oval(0.69, 0.5, 0.62, 1);
        break;
      case "timeline":
        arrow([0, 0.5], [1, 0.5]);
        for (const [index, tick] of [0.12, 0.34, 0.56, 0.78].entries()) {
          const level = index % 2 ? 0.95 : 0.05;
          line([tick, 0.5], [tick, level]);
          oval(tick, 0.5, 0.07, 0.13);
        }
        break;
    }
    surface.stroke();
    for (const [from, to] of heads) arrowHead(surface, from, to);
  }

  function drawGeometry(surface) {
    const { ends: [from, to], control } = shapeDrag;
    const size = Number(byId("size").value);
    surface.save();
    surface.strokeStyle = surface.fillStyle = color.value;
    surface.lineWidth = size;
    surface.lineCap = "round";
    surface.lineJoin = "round";
    if (lineStyle === "dashed") surface.setLineDash([size * 2.5, size * 1.7]);
    if (lineStyle === "dotted") surface.setLineDash([0, size * 2]);
    if (lineTools.has(tool)) {
      surface.beginPath();
      surface.moveTo(...from);
      if (control) surface.quadraticCurveTo(...control, ...to);
      else surface.lineTo(...to);
      surface.stroke();
      if (tool === "arrow" || tool === "double-arrow") arrowHead(surface, from, to);
      if (tool === "double-arrow") arrowHead(surface, to, from);
    } else {
      const x = Math.min(from[0], to[0]);
      const y = Math.min(from[1], to[1]);
      const width = Math.max(1, Math.abs(to[0] - from[0]));
      const height = Math.max(1, Math.abs(to[1] - from[1]));
      if (shapeTools.has(tool)) drawShape(surface, x, y, width, height);
      else drawDiagram(surface, x, y, width, height);
    }
    surface.restore();
  }

  function refreshShape() {
    if (!shapePreview) return;
    shapePreview.clearRect(0, 0, canvas.width, canvas.height);
    if (shapeDrag) drawGeometry(shapePreview);
  }

  function cancelShape() {
    if (!shapeDrag) return;
    shapeDrag = null;
    const captured = pointer;
    pointer = null;
    if (captured !== null && canvas.hasPointerCapture(captured)) canvas.releasePointerCapture(captured);
    refreshShape();
  }

  function curveControl(dx, dy) {
    const [[x1, y1], [x2, y2]] = shapeDrag.ends;
    return [clamp((x1 + x2) / 2 + dx, 0, canvas.width), clamp((y1 + y2) / 2 + dy, 0, canvas.height)];
  }

  function defaultCurve() {
    const [[x1, y1], [x2, y2]] = shapeDrag.ends;
    return curveControl((y2 - y1) * 0.5, (x1 - x2) * 0.5);
  }

  function updateShape(event) {
    const end = point(event);
    const { start, bendFrom } = shapeDrag;
    const anchor = bendFrom || start;
    const dx = end.x - anchor.x;
    const dy = end.y - anchor.y;
    const tap = Math.hypot(dx, dy) <= 4 * boardUnit();
    if (bendFrom) {
      shapeDrag.control = tap ? defaultCurve() : curveControl(dx * 2, dy * 2);
    } else {
      shapeDrag.ends = geometryEnds(start, end, tap, event.shiftKey);
      shapeDrag.control = tool === "curve" && tap ? defaultCurve() : null;
    }
    refreshShape();
    return tap;
  }

  document.addEventListener("pointerdown", event => {
    if (shapeDrag && pointer !== null && event.pointerType === "touch" && !event.isPrimary) cancelShape();
  }, true);
  document.addEventListener("keydown", event => {
    if (event.key === "Escape" && shapeDrag) {
      event.preventDefault();
      cancelShape();
    }
  });

  canvas.addEventListener("pointerdown", event => {
    if (!editable || busy || textDraft || items.length || pointer !== null || event.button !== 0) return;
    if (isGeometry() && event.pointerType === "touch" && !event.isPrimary) return;
    event.preventDefault();
    pointer = event.pointerId;
    canvas.setPointerCapture(pointer);
    if (isGeometry()) {
      if (shapeDrag) shapeDrag.bendFrom = point(event);
      else shapeDrag = { start: point(event) };
      updateShape(event);
      return;
    }
    previous = point(event);
    stroke(previous, previous);
  });
  canvas.addEventListener("pointermove", event => {
    if (pointer !== event.pointerId) return;
    if (shapeDrag) {
      updateShape(event);
      return;
    }
    const samples = event.getCoalescedEvents?.();
    for (const sample of samples?.length ? samples : [event]) {
      const next = point(sample);
      stroke(previous, next);
      previous = next;
    }
  });
  function finishStroke(event) {
    if (pointer !== event.pointerId) return;
    if (shapeDrag) {
      if (event.type !== "pointerup") {
        cancelShape();
        return;
      }
      const tap = updateShape(event);
      pointer = null;
      if (tool === "curve" && !shapeDrag.bendFrom && !tap) {
        shapeDrag.control = defaultCurve();
        refreshShape();
        return;
      }
      drawGeometry(ink);
      cancelShape();
      remember();
      return;
    }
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

  for (const button of toolButtons) {
    button.addEventListener("click", () => selectTool(button.dataset.tool || button.id));
  }
  for (const button of lineStyles) {
    button.addEventListener("click", () => {
      lineStyle = button.dataset.lineStyle;
      for (const choice of lineStyles) choice.setAttribute("aria-pressed", String(choice === button));
      if (shapeDrag) refreshShape();
    });
  }
  for (const control of [shapeFill, byId("size")]) {
    control?.addEventListener("change", () => {
      if (shapeDrag) refreshShape();
    });
  }
  color.addEventListener("input", () => choose(color.value));
  byId("fill").addEventListener("click", () => {
    if (pointer !== null || color.value === paper) return;
    cancelShape();
    setPaper(color.value);
    remember();
  });
  byId("undo").addEventListener("click", () => moveHistory(-1));
  byId("redo").addEventListener("click", () => moveHistory(1));
  byId("clear").addEventListener("click", () => {
    if (pointer !== null || !window.confirm("Clear the whole drawing?")) return;
    cancelShape();
    ink.clearRect(0, 0, canvas.width, canvas.height);
    setPaper(white);
    remember();
  });

  function clamp(value, min, max) {
    return Math.min(max, Math.max(min, value));
  }

  function itemSize(item) {
    return { width: item.size * item.width, height: item.size * item.height };
  }

  function rotate(x, y, angle) {
    const cos = Math.cos(angle);
    const sin = Math.sin(angle);
    return { x: x * cos - y * sin, y: x * sin + y * cos };
  }

  function itemPoint(item, x, y) {
    const offset = rotate(x, y, item.angle);
    return { x: item.x + offset.x, y: item.y + offset.y };
  }

  function itemHandles(item, unit) {
    const { width, height } = itemSize(item);
    const inset = handleRadius * unit;
    const corner = itemPoint(item, width / 2, height / 2);
    const top = itemPoint(item, 0, -height / 2);
    const resize = itemPoint(item, width / 2 + 16 * unit, height / 2 + 16 * unit);
    const turn = itemPoint(item, 0, -height / 2 - 27 * unit);
    for (const grip of [resize, turn]) {
      grip.x = clamp(grip.x, inset, canvas.width - inset);
      grip.y = clamp(grip.y, inset, canvas.height - inset);
      if (Math.hypot(grip.x - item.x, grip.y - item.y) < inset) {
        const inward = item.x < canvas.width / 2 ? 1 : -1;
        grip.x = clamp(item.x + inward * 2 * inset, inset, canvas.width - inset);
      }
    }
    if (Math.hypot(resize.x - turn.x, resize.y - turn.y) < 2 * inset) {
      const direction = resize.x < canvas.width / 2 ? 1 : -1;
      turn.x = clamp(resize.x + direction * 2 * inset, inset, canvas.width - inset);
      if (Math.hypot(turn.x - item.x, turn.y - item.y) < inset) {
        turn.x = clamp(turn.x + direction * 2 * inset, inset, canvas.width - inset);
      }
    }
    return [
      { kind: "resize", anchor: corner, grip: resize, symbol: "↘" },
      { kind: "rotate", anchor: top, grip: turn, symbol: "↻" },
    ];
  }

  function drawItem(surface, item) {
    surface.save();
    surface.translate(item.x, item.y);
    surface.rotate(item.angle);
    if (item.type === "text") {
      drawText(surface, item);
    } else {
      const { width, height } = itemSize(item);
      surface.drawImage(item.image, -width / 2, -height / 2, width, height);
    }
    surface.restore();
  }

  function canvasFont(item, size) {
    return `${item.bold ? 700 : 400} ${size}px ${fonts[item.font]}`;
  }

  function drawText(surface, item) {
    surface.font = canvasFont(item, item.size);
    surface.textAlign = "center";
    surface.textBaseline = "middle";
    surface.fillStyle = item.color;
    if (item.outline) {
      const hex = parseInt(item.color.slice(1), 16);
      const red = hex >> 16;
      const green = (hex >> 8) & 255;
      const blue = hex & 255;
      const brightness = (red * 299 + green * 587 + blue * 114) / 1000;
      surface.strokeStyle = brightness > 145 ? "#202b25" : white;
      surface.lineWidth = item.size * 0.14;
      surface.lineJoin = "round";
    }
    const spacing = item.size * lineHeight;
    for (const [i, line] of item.lines.entries()) {
      const y = (i - (item.lines.length - 1) / 2) * spacing;
      if (item.outline && !item.behind) surface.strokeText(line, 0, y);
      surface.fillText(line, 0, y);
      if (item.outline && item.behind) surface.strokeText(line, 0, y);
    }
  }

  function drawFloatingLayers(surface) {
    surface.save();
    surface.globalCompositeOperation = "destination-over";
    // Each behind item goes under the pixels already present, so start at the front.
    for (let i = items.length - 1; i >= 0; i--) {
      if (items[i].behind) drawItem(surface, items[i]);
    }
    surface.globalCompositeOperation = "source-over";
    for (const item of items) {
      if (!item.behind) drawItem(surface, item);
    }
    surface.restore();
  }

  function boardUnit() {
    return canvas.width / canvas.getBoundingClientRect().width;
  }

  function drawItemSelection(item) {
    const unit = boardUnit();
    const { width, height } = itemSize(item);
    floatingPreview.save();
    floatingPreview.translate(item.x, item.y);
    floatingPreview.rotate(item.angle);
    floatingPreview.strokeStyle = "#fff";
    floatingPreview.lineWidth = 4 * unit;
    floatingPreview.strokeRect(-width / 2, -height / 2, width, height);
    floatingPreview.strokeStyle = "#153e34";
    floatingPreview.lineWidth = 2 * unit;
    floatingPreview.strokeRect(-width / 2, -height / 2, width, height);
    floatingPreview.restore();

    floatingPreview.save();
    floatingPreview.strokeStyle = "#153e34";
    floatingPreview.lineWidth = 2 * unit;
    floatingPreview.font = `bold ${16 * unit}px system-ui`;
    floatingPreview.textAlign = "center";
    floatingPreview.textBaseline = "middle";
    for (const { anchor, grip, symbol } of itemHandles(item, unit)) {
      floatingPreview.beginPath();
      floatingPreview.moveTo(anchor.x, anchor.y);
      floatingPreview.lineTo(grip.x, grip.y);
      floatingPreview.stroke();
      floatingPreview.beginPath();
      floatingPreview.arc(grip.x, grip.y, 11 * unit, 0, 2 * Math.PI);
      floatingPreview.fillStyle = "#fffdf8";
      floatingPreview.fill();
      floatingPreview.stroke();
      floatingPreview.fillStyle = "#153e34";
      floatingPreview.fillText(symbol, grip.x, grip.y);
    }
    floatingPreview.restore();
  }

  function scheduleFloatingPreview() {
    if (floatingFrame !== null || floatingOverlay.hidden) return;
    floatingFrame = requestAnimationFrame(() => {
      floatingFrame = null;
      if (floatingOverlay.hidden) return;
      floatingPreview.clearRect(0, 0, canvas.width, canvas.height);
      floatingPreview.drawImage(canvas, 0, 0);
      drawFloatingLayers(floatingPreview);
      floatingPreview.globalCompositeOperation = "destination-over";
      floatingPreview.fillStyle = paper;
      floatingPreview.fillRect(0, 0, canvas.width, canvas.height);
      floatingPreview.globalCompositeOperation = "source-over";
      if (selectedItem) drawItemSelection(selectedItem);
    });
  }

  function itemAt(position) {
    let behind = null;
    for (let i = items.length - 1; i >= 0; i--) {
      const item = items[i];
      const local = rotate(position.x - item.x, position.y - item.y, -item.angle);
      const { width, height } = itemSize(item);
      if (Math.abs(local.x) > width / 2 || Math.abs(local.y) > height / 2) continue;
      if (!item.behind) return item;
      behind ??= item;
    }
    return behind;
  }

  function handleAt(position) {
    const unit = boardUnit();
    let closest = handleRadius * unit;
    let match = null;
    for (const handle of itemHandles(selectedItem, unit)) {
      const distance = Math.hypot(position.x - handle.grip.x, position.y - handle.grip.y);
      if (distance > closest) continue;
      closest = distance;
      match = handle;
    }
    return match;
  }

  function fingerPair(first, second) {
    const dx = second.x - first.x;
    const dy = second.y - first.y;
    return {
      x: (first.x + second.x) / 2,
      y: (first.y + second.y) / 2,
      distance: Math.hypot(dx, dy),
      angle: Math.atan2(dy, dx),
    };
  }

  function beginFloatingGesture(kind, handle, editOnTap = false) {
    const [first, second] = floatingPointers.values();
    const { x, y, size, angle } = selectedItem;
    floatingGesture = { kind, x, y, size, angle, from: first.position, handle, editOnTap };
    if (second) {
      floatingGesture.kind = "pinch";
      floatingGesture.pair = fingerPair(first.position, second.position);
    }
  }

  function cancelFloatingGesture() {
    for (const id of floatingPointers.keys()) {
      if (floatingOverlay.hasPointerCapture(id)) floatingOverlay.releasePointerCapture(id);
    }
    floatingPointers.clear();
    floatingGesture = null;
  }

  function limitItemSize(size) {
    if (selectedItem.type === "text") return clamp(size, 6, canvas.width);
    return clamp(size, 40, 2 * canvas.width);
  }

  function moveItem(x, y) {
    // Keep the centre reachable when a large item is cropped by the board.
    selectedItem.x = clamp(x, 0, canvas.width);
    selectedItem.y = clamp(y, 0, canvas.height);
  }

  floatingOverlay.addEventListener("pointerdown", event => {
    if (!editable || busy || textDraft || event.button !== 0 || floatingPointers.size >= 2) return;
    const position = point(event);
    const first = floatingPointers.values().next().value;
    let kind = "move";
    let handle;
    let editOnTap = false;
    if (first) {
      if (first.type !== "touch" || event.pointerType !== "touch") return;
    } else {
      handle = selectedItem && handleAt(position);
      if (handle) {
        kind = handle.kind;
      } else {
        const item = itemAt(position);
        if (item) {
          editOnTap = item === selectedItem && item.type === "text";
          selectedItem = item;
          updateControls();
        } else {
          // Wait for a tap to finish so a second finger can still start a pinch.
          kind = "deselect";
        }
      }
    }
    if (!selectedItem) return;
    event.preventDefault();
    floatingPointers.set(event.pointerId, { type: event.pointerType, position });
    floatingOverlay.setPointerCapture(event.pointerId);
    beginFloatingGesture(kind, handle, editOnTap);
  });

  function updateFloatingGesture(event) {
    const active = floatingPointers.get(event.pointerId);
    if (!active) return;
    const position = active.position = point(event);
    const { kind, x, y, size, angle, from, handle, pair } = floatingGesture;
    const dx = position.x - from.x;
    const dy = position.y - from.y;
    if (floatingGesture.editOnTap && Math.hypot(dx, dy) <= 8 * boardUnit()) return;
    floatingGesture.editOnTap = false;

    switch (kind) {
      case "move":
        moveItem(x + dx, y + dy);
        break;
      case "resize": {
        const axisX = handle.grip.x - x;
        const axisY = handle.grip.y - y;
        const lengthSquared = Math.max(1, axisX * axisX + axisY * axisY);
        selectedItem.size = limitItemSize(size * (1 + (dx * axisX + dy * axisY) / lengthSquared));
        break;
      }
      case "rotate":
        selectedItem.angle = angle + Math.atan2(position.y - y, position.x - x)
          - Math.atan2(from.y - y, from.x - x);
        break;
      case "pinch": {
        const [first, second] = floatingPointers.values();
        const next = fingerPair(first.position, second.position);
        const turn = next.angle - pair.angle;
        selectedItem.size = limitItemSize(size * next.distance / Math.max(1, pair.distance));
        selectedItem.angle = angle + turn;
        const scale = selectedItem.size / size;
        const offset = rotate((x - pair.x) * scale, (y - pair.y) * scale, turn);
        moveItem(next.x + offset.x, next.y + offset.y);
        break;
      }
      default:
        return;
    }
    scheduleFloatingPreview();
  }

  function finishFloatingGesture(event) {
    const active = floatingPointers.get(event.pointerId);
    if (!active) return;
    if (event.type === "pointerup") updateFloatingGesture(event);
    floatingPointers.delete(event.pointerId);
    if (floatingPointers.size) {
      beginFloatingGesture("move");
      return;
    }
    const { kind, from, editOnTap } = floatingGesture;
    floatingGesture = null;
    if (event.type !== "pointerup") return;
    if (editOnTap) {
      openTextEditor(selectedItem);
    } else if (kind === "deselect"
        && Math.hypot(active.position.x - from.x, active.position.y - from.y) <= 8 * boardUnit()) {
      selectedItem = null;
      updateControls();
    }
  }

  floatingOverlay.addEventListener("pointermove", updateFloatingGesture);
  for (const event of ["pointerup", "pointercancel", "lostpointercapture"]) {
    floatingOverlay.addEventListener(event, finishFloatingGesture);
  }
  window.addEventListener("resize", scheduleFloatingPreview);

  function itemNeighbor(step) {
    const index = items.indexOf(selectedItem);
    if (index < 0) return -1;
    // Items on opposite sides of the ink always render in separate layers.
    for (let i = index + step; i >= 0 && i < items.length; i += step) {
      if (items[i].behind === selectedItem.behind) return i;
    }
    return -1;
  }

  function moveItemOrder(step) {
    const next = itemNeighbor(step);
    if (next < 0) return;
    const index = items.indexOf(selectedItem);
    [items[index], items[next]] = [items[next], items[index]];
    updateControls();
  }

  function releaseItem(item) {
    if (item.type !== "photo") return;
    item.image.width = 0;
    item.image.height = 0;
  }

  function placeItems() {
    if (!items.length) return;
    drawFloatingLayers(ink);
    for (const item of items) releaseItem(item);
    items.length = 0;
    selectedItem = null;
    showItemNotice("");
    remember();
  }

  floatingForward.addEventListener("click", () => moveItemOrder(1));
  floatingBack.addEventListener("click", () => moveItemOrder(-1));
  floatingDelete.addEventListener("click", () => {
    if (!selectedItem) return;
    cancelFloatingGesture();
    items.splice(items.indexOf(selectedItem), 1);
    releaseItem(selectedItem);
    selectedItem = items[items.length - 1] || null;
    showItemNotice("");
    updateControls();
  });
  floatingBehind.addEventListener("click", () => {
    if (!selectedItem) return;
    selectedItem.behind = !selectedItem.behind;
    updateControls();
  });
  byId("place-items").addEventListener("click", () => {
    if (applyTextEditor()) placeItems();
  });

  function addItem(item) {
    const offsets = [0, 1, -1, 2, -2];
    const x = canvas.width / 2 + 32 * offsets[items.length % offsets.length];
    const y = canvas.height / 2 + 32 * offsets[Math.floor(items.length / offsets.length)];
    selectedItem = { ...item, x, y, angle: 0, behind: false };
    items.push(selectedItem);
  }

  function openTextEditor(item = null) {
    if (!editable || busy || textDraft || pointer !== null) return;
    if (!item && items.length >= itemLimit) {
      showItemNotice(itemLimitMessage);
      return;
    }
    showItemNotice("");
    textDraft = { item, color: item?.color ?? brushColor };
    textWords.value = item?.lines.join("\n") ?? "";
    textWords.setCustomValidity("");
    textFont.value = item?.font ?? "sans";
    textBold.checked = item?.bold ?? true;
    textOutline.checked = item?.outline ?? false;
    byId("text-apply").textContent = item ? "Update text" : "Add to canvas";
    byId("text-colours").append(colourControls);
    palette.setAttribute("aria-label", "Text colours");
    syncPalette(textDraft.color);
    textEditor.hidden = false;
    updateControls();
    textWords.focus();
  }

  function closeTextEditor() {
    textDraft = null;
    textEditor.hidden = true;
    byId("brush-colours").append(colourControls);
    palette.setAttribute("aria-label", "Brush colours");
    syncPalette(brushColor);
  }

  function applyTextEditor() {
    if (!textDraft) return true;
    const words = textWords.value;
    const lines = words.split("\n");
    let error = "";
    if (!words.trim()) {
      error = "Enter some text for your drawing.";
    } else if (Array.from(words).length > 120 || lines.length > 4) {
      error = "Use up to 120 characters across 4 lines.";
    }
    textWords.setCustomValidity(error);
    if (!textWords.reportValidity()) return false;

    const style = {
      type: "text",
      lines,
      color: textDraft.color,
      font: textFont.value,
      bold: textBold.checked,
      outline: textOutline.checked,
    };
    const referenceSize = 100;
    ink.save();
    ink.font = canvasFont(style, referenceSize);
    const width = Math.max(...lines.map(line => ink.measureText(line).width)) / referenceSize + 0.2;
    ink.restore();
    const dimensions = { width, height: lines.length * lineHeight };
    if (textDraft.item) {
      Object.assign(textDraft.item, style, dimensions);
    } else {
      const size = Math.min(66, canvas.width * 0.8 / width);
      addItem({ ...style, ...dimensions, size });
    }
    closeTextEditor();
    showItemNotice("");
    updateControls();
    return true;
  }

  textAdd.addEventListener("click", () => openTextEditor());
  textEdit.addEventListener("click", () => openTextEditor(selectedItem));
  textWords.addEventListener("input", () => textWords.setCustomValidity(""));
  textEditor.addEventListener("submit", event => {
    event.preventDefault();
    if (applyTextEditor()) textEdit.focus();
  });
  byId("text-cancel").addEventListener("click", () => {
    const returnFocus = textDraft.item ? textEdit : textAdd;
    closeTextEditor();
    updateControls();
    returnFocus.focus();
  });

  async function importPhoto(file) {
    const image = await loadImage(file);
    if (!image.naturalWidth || !image.naturalHeight) throw new Error("Empty photo");
    const longest = Math.max(image.naturalWidth, image.naturalHeight);
    const width = image.naturalWidth / longest;
    const height = image.naturalHeight / longest;
    const size = Math.min(canvas.width * 0.5 / width, canvas.height * 0.8 / height);
    const texture = document.createElement("canvas");
    const pixels = Math.min(longest, canvas.width);
    texture.width = Math.max(1, Math.round(pixels * width));
    texture.height = Math.max(1, Math.round(pixels * height));
    texture.getContext("2d").drawImage(image, 0, 0, texture.width, texture.height);
    addItem({ type: "photo", image: texture, width, height, size });
  }

  photoPicker.addEventListener("change", async () => {
    const files = Array.from(photoPicker.files);
    photoPicker.value = "";
    if (!files.length || pointer !== null || !editable || busy || textDraft) return;
    if (items.length >= itemLimit) {
      showItemNotice(itemLimitMessage);
      return;
    }
    busy = true;
    updateControls();
    showItemNotice("Opening photos…");
    let failures = 0;
    let capped = false;
    for (const file of files) {
      if (items.length === itemLimit) {
        capped = true;
        break;
      }
      try {
        await importPhoto(file);
      } catch {
        failures++;
      }
    }
    const notices = [];
    if (failures) notices.push("Some photos couldn't be opened. Try PNG or JPEG files.");
    if (capped) notices.push(itemLimitMessage);
    showItemNotice(notices.join(" "));
    busy = false;
    updateControls();
  });

  function queueDraft() {
    draftPending = true;
    clearTimeout(draftTimer);
    draftTimer = setTimeout(writeDraft, 650);
  }

  function writeDraft() {
    if (!draftPending && pointer === null) return;
    const draft = { paper, baseUpdated, at: Date.now() };
    if (!art) Object.assign(draft, { note: note.value, gif: gif.value, showOk: gallery.checked });
    try {
      draft.image = canvas.toDataURL("image/png");
      localStorage.setItem(draftKey, JSON.stringify(draft));
    } catch {
      try {
        draft.image = canvas.toDataURL("image/webp", 0.92);
        localStorage.setItem(draftKey, JSON.stringify(draft));
      } catch {
        if (!draftWarning) {
          const warning = art ? "This browser couldn't keep a draft. Save and post to keep your drawing."
            : "This browser couldn't keep a draft. Save your gift to keep this drawing.";
          message(warning, "bad");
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

  if (!art) {
    note.addEventListener("input", queueDraft);
    gif.addEventListener("input", () => {
      gif.setCustomValidity("");
      queueDraft();
    });
    gallery.addEventListener("change", queueDraft);
  }
  window.addEventListener("pagehide", writeDraft);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") writeDraft();
  });

  function readGif() {
    const value = gif.value.trim();
    if (!value) return "";
    const authority = /^https:\/\/([^/\\?#]+)/i.exec(value)?.[1];
    if (!authority || /[@:]/.test(authority) || /[\u0000-\u001f\u007f]/u.test(value)
        || Array.from(value).length > 300) return null;
    try {
      const link = new URL(value);
      const labels = link.hostname.split(".");
      const base = labels.slice(-2).join(".");
      if (link.protocol === "https:" && !link.username && !link.password && !link.port
          && labels.every(Boolean) && (base === "tenor.com" || base === "giphy.com")
          && Array.from(link.href).length <= 300) return value;
    } catch {
      // The caller reports the same validation message for all invalid links.
    }
    return null;
  }

  async function responseData(response) {
    if (response.headers.get("Content-Type")?.startsWith("text/plain")) {
      return { error: await response.text() };
    }
    return response.json().catch(() => null);
  }

  function artPosted(data) {
    editable = false;
    clearTimeout(draftTimer);
    draftPending = false;
    try {
      localStorage.removeItem(draftKey);
    } catch {
      // A successful Discord post does not depend on browser storage.
    }
    message(data.message || "Your drawing was posted.", "good");
    const link = document.createElement("a");
    link.href = data.message_url;
    link.textContent = "Open Discord message";
    status.append(" ", link);
  }

  function showArtDestination(data) {
    if (!/^\d+$/.test(data.guild) || !/^\d+$/.test(data.art_channel)) return;
    const link = document.createElement("a");
    link.href = `https://discord.com/channels/${data.guild}/${data.art_channel}`;
    link.textContent = "the art channel";
    byId("art-destination").replaceWith(link);
  }

  byId("save").addEventListener("click", async () => {
    if (!editable || busy || pointer !== null) return;
    const gifLink = art ? "" : readGif();
    if (gifLink === null) {
      gif.setCustomValidity(gifError);
      gif.reportValidity();
      return;
    }
    if (!applyTextEditor()) return;
    busy = true;
    updateControls();
    message(art ? "Posting your drawing…" : "Saving your gift…");
    const saveError = art ? "Your drawing couldn't be posted. Try again." : "Your gift couldn't be saved. Try again.";
    try {
      placeItems();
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
      form.append("png", png, art ? "art.png" : "gift.png");
      if (!art) {
        form.append("note", note.value);
        form.append("gif", gifLink);
        form.append("show_ok", String(gallery.checked));
        form.append("spliced", String(spliced));
      }
      if (practice) {
        message("Practice page: nothing is saved here. Your real link comes after the draw.", "good");
        return;
      }
      const res = await fetch(`${url}/${art ? "post" : "gift"}`, { ...requestOptions, method: "POST", body: form });
      if (res.status === 404 || res.status === (art ? 410 : 409)) editable = false;
      const data = await responseData(res);
      if (!res.ok) {
        let fallback = saveError;
        if (res.status === 404) fallback = art ? "This drawing link is no longer open." : "This gift link is no longer open.";
        throw new Error(data?.error || fallback);
      }
      if (art) {
        if (!data?.message_url) throw new Error(saveError);
        artPosted(data);
        return;
      }
      baseUpdated = data.updated_at;
      gif.value = gifLink ? new URL(gifLink).href : "";
      draftPending = true;
      writeDraft();
      message(data.message, "good");
    } catch (err) {
      message(err.message || saveError, "bad");
    } finally {
      busy = false;
      updateControls();
    }
  });

  async function start() {
    try {
      const res = await fetch(`${url}/state`, requestOptions);
      if (!res.ok) {
        if (!art) byId("studio").hidden = true;
        const error = art ? (await responseData(res))?.error : null;
        const closed = art ? "This drawing link is no longer open." : "This gift link is no longer open.";
        message(error || (res.status === 404 ? closed : "The drawing page couldn't be loaded. Try reloading."), "bad");
        return;
      }
      const data = await res.json();
      editable = data.editable;
      if (art) showArtDestination(data);
      if (art && data.message_url) {
        loaded = true;
        artPosted(data);
        updateControls();
        return;
      }
      if (!art) {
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
        gif.value = data.gift?.gif || "";
      }

      const draft = editable && readDraft();
      let restored = false;
      if (draft && (draft.baseUpdated === baseUpdated || draft.at > baseUpdated * 1000)) {
        try {
          const image = await loadImage(draft.image);
          ink.drawImage(image, 0, 0);
          setPaper(draft.paper);
          if (!art) {
            note.value = draft.note || "";
            if (typeof draft.gif === "string") gif.value = draft.gif;
            gallery.checked = draft.showOk !== false;
          }
          restored = true;
          message("Draft restored from this browser.", "good");
        } catch {
          // A damaged draft can still fall back to the server copy.
        }
      }
      if (!restored && !art && data.gift) {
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
      if (!editable) message(data.closed || data.message || "Drawings are closed.");
      loaded = true;
      remember(false);
      byId("studio").hidden = false;
    } catch (err) {
      message(err.message || "The drawing page couldn't be loaded. Try reloading.", "bad");
    }
  }

  start();
})();
