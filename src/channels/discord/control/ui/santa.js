// The canvas holds a transparent ink layer. The paper sits behind it while
// drawing and is added to the PNG when the gift is saved.
(() => {
  "use strict";

  const byId = id => document.getElementById(id);
  const canvas = byId("drawing");
  const ink = canvas.getContext("2d");
  const photoOverlay = byId("photo-overlay");
  const photoPreview = photoOverlay.getContext("2d");
  const photoTools = byId("photo-tools");
  const photoPicker = byId("picture");
  const photoPickerLabel = photoPicker.closest("label");
  const photoNotice = byId("photo-notice");
  const photoForward = byId("photo-forward");
  const photoBack = byId("photo-back");
  const photoDelete = byId("photo-delete");
  const photoBehind = byId("photo-behind");
  const controls = byId("controls");
  const note = byId("note");
  const gallery = byId("gallery");
  const color = byId("color");
  const palette = byId("palette");
  const status = byId("status");
  const url = location.pathname;
  let draftKey = `santa-draft:${url}`;
  const historyLimit = 31;
  const photoLimit = 20;
  const photoLimitMessage = "You can edit 20 photos at a time. Place them to add more.";
  const handleRadius = 18; // CSS pixels, regardless of how the board is scaled.
  const white = "#ffffff";
  const requestOptions = { credentials: "omit", cache: "no-store" };
  const colours = [
    ["Ink", "#202b25"], ["Slate", "#657275"], ["White", white], ["Cream", "#f7e5bf"],
    ["Brick", "#9f3039"], ["Cherry", "#dc4347"], ["Rose", "#f79ca6"], ["Orange", "#eb7d31"],
    ["Gold", "#efbf46"], ["Umber", "#88533b"], ["Pine", "#1f674a"], ["Mint", "#76b98f"],
    ["Sky", "#6dbbdb"], ["Blue", "#314aa1"], ["Purple", "#71529b"], ["Plum", "#a64e82"],
  ];
  const history = [];
  const photos = [];
  const photoPointers = new Map();
  let selectedPhoto = null;
  let photoGesture = null;
  let photoFrame = null;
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

  function showPhotoNotice(words) {
    photoNotice.textContent = words;
    photoNotice.hidden = !editable || !words;
  }

  function updateControls() {
    const showPhotos = editable && photos.length > 0;
    controls.disabled = !editable || busy;
    canvas.setAttribute("aria-disabled", String(!editable || busy || showPhotos));
    byId("undo").disabled = index <= 0;
    byId("redo").disabled = index >= history.length - 1;

    photoPickerLabel.hidden = !editable;
    if (!editable) photoNotice.hidden = true;
    photoOverlay.hidden = photoTools.hidden = !showPhotos;
    photoOverlay.setAttribute("aria-disabled", String(!editable || busy));
    photoForward.disabled = photoNeighbor(1) < 0;
    photoBack.disabled = photoNeighbor(-1) < 0;
    photoDelete.disabled = photoBehind.disabled = !selectedPhoto;
    photoBehind.setAttribute("aria-pressed", String(selectedPhoto?.behind === true));
    if (busy || !showPhotos) cancelPhotoGesture();
    if (showPhotos) schedulePhotoPreview();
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
    if (!editable || busy || photos.length || pointer !== null || event.button !== 0) return;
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

  function clamp(value, min, max) {
    return Math.min(max, Math.max(min, value));
  }

  function photoSize(photo) {
    return { width: photo.size * photo.width, height: photo.size * photo.height };
  }

  function rotate(x, y, angle) {
    const cos = Math.cos(angle);
    const sin = Math.sin(angle);
    return { x: x * cos - y * sin, y: x * sin + y * cos };
  }

  function photoPoint(photo, x, y) {
    const offset = rotate(x, y, photo.angle);
    return { x: photo.x + offset.x, y: photo.y + offset.y };
  }

  function photoHandles(photo, unit) {
    const { width, height } = photoSize(photo);
    const inset = handleRadius * unit;
    const corner = photoPoint(photo, width / 2, height / 2);
    const top = photoPoint(photo, 0, -height / 2);
    const resize = photoPoint(photo, width / 2 + 16 * unit, height / 2 + 16 * unit);
    const turn = photoPoint(photo, 0, -height / 2 - 27 * unit);
    for (const grip of [resize, turn]) {
      grip.x = clamp(grip.x, inset, canvas.width - inset);
      grip.y = clamp(grip.y, inset, canvas.height - inset);
      if (Math.hypot(grip.x - photo.x, grip.y - photo.y) < inset) {
        const inward = photo.x < canvas.width / 2 ? 1 : -1;
        grip.x = clamp(photo.x + inward * 2 * inset, inset, canvas.width - inset);
      }
    }
    if (Math.hypot(resize.x - turn.x, resize.y - turn.y) < 2 * inset) {
      const direction = resize.x < canvas.width / 2 ? 1 : -1;
      turn.x = clamp(resize.x + direction * 2 * inset, inset, canvas.width - inset);
      if (Math.hypot(turn.x - photo.x, turn.y - photo.y) < inset) {
        turn.x = clamp(turn.x + direction * 2 * inset, inset, canvas.width - inset);
      }
    }
    return [
      { kind: "resize", anchor: corner, grip: resize, symbol: "↘" },
      { kind: "rotate", anchor: top, grip: turn, symbol: "↻" },
    ];
  }

  function drawPhoto(surface, photo) {
    const { width, height } = photoSize(photo);
    surface.save();
    surface.translate(photo.x, photo.y);
    surface.rotate(photo.angle);
    surface.drawImage(photo.image, -width / 2, -height / 2, width, height);
    surface.restore();
  }

  function drawPhotoLayers(surface) {
    surface.save();
    surface.globalCompositeOperation = "destination-over";
    // Each behind photo goes under the pixels already present, so start at the front.
    for (let i = photos.length - 1; i >= 0; i--) {
      if (photos[i].behind) drawPhoto(surface, photos[i]);
    }
    surface.globalCompositeOperation = "source-over";
    for (const photo of photos) {
      if (!photo.behind) drawPhoto(surface, photo);
    }
    surface.restore();
  }

  function boardUnit() {
    return canvas.width / canvas.getBoundingClientRect().width;
  }

  function drawPhotoSelection(photo) {
    const unit = boardUnit();
    const { width, height } = photoSize(photo);
    photoPreview.save();
    photoPreview.translate(photo.x, photo.y);
    photoPreview.rotate(photo.angle);
    photoPreview.strokeStyle = "#fff";
    photoPreview.lineWidth = 4 * unit;
    photoPreview.strokeRect(-width / 2, -height / 2, width, height);
    photoPreview.strokeStyle = "#153e34";
    photoPreview.lineWidth = 2 * unit;
    photoPreview.strokeRect(-width / 2, -height / 2, width, height);
    photoPreview.restore();

    photoPreview.save();
    photoPreview.strokeStyle = "#153e34";
    photoPreview.lineWidth = 2 * unit;
    photoPreview.font = `bold ${16 * unit}px system-ui`;
    photoPreview.textAlign = "center";
    photoPreview.textBaseline = "middle";
    for (const { anchor, grip, symbol } of photoHandles(photo, unit)) {
      photoPreview.beginPath();
      photoPreview.moveTo(anchor.x, anchor.y);
      photoPreview.lineTo(grip.x, grip.y);
      photoPreview.stroke();
      photoPreview.beginPath();
      photoPreview.arc(grip.x, grip.y, 11 * unit, 0, 2 * Math.PI);
      photoPreview.fillStyle = "#fffdf8";
      photoPreview.fill();
      photoPreview.stroke();
      photoPreview.fillStyle = "#153e34";
      photoPreview.fillText(symbol, grip.x, grip.y);
    }
    photoPreview.restore();
  }

  function schedulePhotoPreview() {
    if (photoFrame !== null || photoOverlay.hidden) return;
    photoFrame = requestAnimationFrame(() => {
      photoFrame = null;
      if (photoOverlay.hidden) return;
      photoPreview.clearRect(0, 0, canvas.width, canvas.height);
      photoPreview.drawImage(canvas, 0, 0);
      drawPhotoLayers(photoPreview);
      photoPreview.globalCompositeOperation = "destination-over";
      photoPreview.fillStyle = paper;
      photoPreview.fillRect(0, 0, canvas.width, canvas.height);
      photoPreview.globalCompositeOperation = "source-over";
      if (selectedPhoto) drawPhotoSelection(selectedPhoto);
    });
  }

  function photoAt(position) {
    let behind = null;
    for (let i = photos.length - 1; i >= 0; i--) {
      const photo = photos[i];
      const local = rotate(position.x - photo.x, position.y - photo.y, -photo.angle);
      const { width, height } = photoSize(photo);
      if (Math.abs(local.x) > width / 2 || Math.abs(local.y) > height / 2) continue;
      if (!photo.behind) return photo;
      behind ??= photo;
    }
    return behind;
  }

  function handleAt(position) {
    const unit = boardUnit();
    let closest = handleRadius * unit;
    let match = null;
    for (const handle of photoHandles(selectedPhoto, unit)) {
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

  function beginPhotoGesture(kind, handle) {
    const [first, second] = photoPointers.values();
    const { x, y, size, angle } = selectedPhoto;
    photoGesture = { kind, x, y, size, angle, from: first.position, handle };
    if (second) {
      photoGesture.kind = "pinch";
      photoGesture.pair = fingerPair(first.position, second.position);
    }
  }

  function cancelPhotoGesture() {
    for (const id of photoPointers.keys()) {
      if (photoOverlay.hasPointerCapture(id)) photoOverlay.releasePointerCapture(id);
    }
    photoPointers.clear();
    photoGesture = null;
  }

  function limitPhotoSize(size) {
    return clamp(size, 40, 2 * canvas.width);
  }

  function movePhoto(x, y) {
    // Keep the centre reachable when a large photo is cropped by the board.
    selectedPhoto.x = clamp(x, 0, canvas.width);
    selectedPhoto.y = clamp(y, 0, canvas.height);
  }

  photoOverlay.addEventListener("pointerdown", event => {
    if (!editable || busy || event.button !== 0 || photoPointers.size >= 2) return;
    const position = point(event);
    const first = photoPointers.values().next().value;
    let kind = "move";
    let handle;
    if (first) {
      if (first.type !== "touch" || event.pointerType !== "touch") return;
    } else {
      handle = selectedPhoto && handleAt(position);
      if (handle) {
        kind = handle.kind;
      } else {
        const photo = photoAt(position);
        if (photo) {
          selectedPhoto = photo;
          updateControls();
        } else {
          // Wait for a tap to finish so a second finger can still start a pinch.
          kind = "deselect";
        }
      }
    }
    if (!selectedPhoto) return;
    event.preventDefault();
    photoPointers.set(event.pointerId, { type: event.pointerType, position });
    photoOverlay.setPointerCapture(event.pointerId);
    beginPhotoGesture(kind, handle);
  });

  function updatePhotoGesture(event) {
    const active = photoPointers.get(event.pointerId);
    if (!active) return;
    const position = active.position = point(event);
    const { kind, x, y, size, angle, from, handle, pair } = photoGesture;
    const dx = position.x - from.x;
    const dy = position.y - from.y;

    switch (kind) {
      case "move":
        movePhoto(x + dx, y + dy);
        break;
      case "resize": {
        const axisX = handle.grip.x - x;
        const axisY = handle.grip.y - y;
        const lengthSquared = Math.max(1, axisX * axisX + axisY * axisY);
        selectedPhoto.size = limitPhotoSize(size * (1 + (dx * axisX + dy * axisY) / lengthSquared));
        break;
      }
      case "rotate":
        selectedPhoto.angle = angle + Math.atan2(position.y - y, position.x - x)
          - Math.atan2(from.y - y, from.x - x);
        break;
      case "pinch": {
        const [first, second] = photoPointers.values();
        const next = fingerPair(first.position, second.position);
        const turn = next.angle - pair.angle;
        selectedPhoto.size = limitPhotoSize(size * next.distance / Math.max(1, pair.distance));
        selectedPhoto.angle = angle + turn;
        const scale = selectedPhoto.size / size;
        const offset = rotate((x - pair.x) * scale, (y - pair.y) * scale, turn);
        movePhoto(next.x + offset.x, next.y + offset.y);
        break;
      }
      default:
        return;
    }
    schedulePhotoPreview();
  }

  function finishPhotoGesture(event) {
    const active = photoPointers.get(event.pointerId);
    if (!active) return;
    if (event.type === "pointerup") updatePhotoGesture(event);
    photoPointers.delete(event.pointerId);
    if (photoPointers.size) {
      beginPhotoGesture("move");
      return;
    }
    const { kind, from } = photoGesture;
    photoGesture = null;
    if (kind === "deselect" && event.type === "pointerup"
        && Math.hypot(active.position.x - from.x, active.position.y - from.y) <= 8 * boardUnit()) {
      selectedPhoto = null;
      updateControls();
    }
  }

  photoOverlay.addEventListener("pointermove", updatePhotoGesture);
  for (const event of ["pointerup", "pointercancel", "lostpointercapture"]) {
    photoOverlay.addEventListener(event, finishPhotoGesture);
  }
  window.addEventListener("resize", schedulePhotoPreview);

  function photoNeighbor(step) {
    const index = photos.indexOf(selectedPhoto);
    if (index < 0) return -1;
    // Photos on opposite sides of the ink always render in separate layers.
    for (let i = index + step; i >= 0 && i < photos.length; i += step) {
      if (photos[i].behind === selectedPhoto.behind) return i;
    }
    return -1;
  }

  function movePhotoOrder(step) {
    const next = photoNeighbor(step);
    if (next < 0) return;
    const index = photos.indexOf(selectedPhoto);
    [photos[index], photos[next]] = [photos[next], photos[index]];
    updateControls();
  }

  function releasePhoto(photo) {
    photo.image.width = 0;
    photo.image.height = 0;
  }

  function placePhotos() {
    if (!photos.length) return;
    drawPhotoLayers(ink);
    for (const photo of photos) releasePhoto(photo);
    photos.length = 0;
    selectedPhoto = null;
    showPhotoNotice("");
    remember();
  }

  photoForward.addEventListener("click", () => movePhotoOrder(1));
  photoBack.addEventListener("click", () => movePhotoOrder(-1));
  photoDelete.addEventListener("click", () => {
    if (!selectedPhoto) return;
    cancelPhotoGesture();
    photos.splice(photos.indexOf(selectedPhoto), 1);
    releasePhoto(selectedPhoto);
    selectedPhoto = photos[photos.length - 1] || null;
    showPhotoNotice("");
    updateControls();
  });
  photoBehind.addEventListener("click", () => {
    if (!selectedPhoto) return;
    selectedPhoto.behind = !selectedPhoto.behind;
    updateControls();
  });
  byId("place-photos").addEventListener("click", placePhotos);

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
    const offsets = [0, 1, -1, 2, -2];
    const x = canvas.width / 2 + 32 * offsets[photos.length % offsets.length];
    const y = canvas.height / 2 + 32 * offsets[Math.floor(photos.length / offsets.length)];
    selectedPhoto = { image: texture, width, height, x, y, size, angle: 0, behind: false };
    photos.push(selectedPhoto);
  }

  photoPicker.addEventListener("change", async () => {
    const files = Array.from(photoPicker.files);
    photoPicker.value = "";
    if (!files.length || pointer !== null || !editable || busy) return;
    if (photos.length >= photoLimit) {
      showPhotoNotice(photoLimitMessage);
      return;
    }
    busy = true;
    updateControls();
    showPhotoNotice("Opening photos…");
    let failures = 0;
    let capped = false;
    for (const file of files) {
      if (photos.length === photoLimit) {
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
    if (capped) notices.push(photoLimitMessage);
    showPhotoNotice(notices.join(" "));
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
      placePhotos();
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
