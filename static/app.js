const SHIFT_TITLES = {
  morning_1: "Утро · Выезд (09:10 / 09:20)",
  morning_2: "Утро · Выезд (10:20 / 10:30)",
  evening_1830: "Вечер · Выезд 18:30",
  evening_2210: "Вечер · Выезд 22:10",
  evening_2300: "Вечер · Выезд 23:00"
};

function getDeviceToken() {
  let t = localStorage.getItem("shuttle_device_token");
  if (!t) {
    t = (window.crypto && crypto.randomUUID)
      ? crypto.randomUUID()
      : "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, function (c) {
        const r = Math.random() * 16 | 0;
        return (c === "x" ? r : (r & 0x3 | 0x8)).toString(16);
      });
    localStorage.setItem("shuttle_device_token", t);
  }
  return t;
}

let state = {
  employeeId: Number(localStorage.getItem("shuttle_employee_id")) || null,
  userName: localStorage.getItem("shuttle_user_name") || "",
  employeePin: localStorage.getItem("shuttle_employee_pin") || "",
  deviceToken: getDeviceToken(),
  adminPin: localStorage.getItem("shuttle_admin_pin") || "",
  session: null,
  drivers: [],
  hasMorningBooking: false,
  hasEveningBooking: false,
  schedule: null,
  selectedDate: formatLocalDate(new Date()),
  mobileTab: "morning"
};

function formatLocalDate(d) {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

function authHeaders() {
  return state.adminPin ? { "X-Admin-Pin": state.adminPin } : {};
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function showError(msg) {
  const box = document.getElementById("errBox");
  box.style.display = "block";
  box.textContent = msg;
}

async function init() {
  initTheme();
  renderDateBar();
  updateStickyOffset();
  window.addEventListener("resize", updateStickyOffset);
  window.addEventListener("orientationchange", () => setTimeout(updateStickyOffset, 150));
  if (!state.userName || !state.employeePin) {
    openNameModal();
  }
  if (state.adminPin) {
    await restoreSession(state.adminPin);
  }
  updateHeaderUI();
  loadSchedule();
  loadAppVersion();
  connectWebSocket();
  if (state.userName && state.employeePin) {
    initWebPush();
  }
  if (state.session && state.session.role === "auditor") {
    openLogsModal();
  }
}

function updateStickyOffset() {
  const header = document.querySelector("header");
  if (!header) return;
  const h = header.offsetHeight || 0;
  document.documentElement.style.setProperty("--header-h", h + "px");
}

async function loadAppVersion() {
  try {
    const res = await fetch("/api/version");
    if (res.ok) {
      const data = await res.json();
      const elVer = document.getElementById("appVersion");
      if (elVer) elVer.textContent = data.version;
    }
  } catch (_) { }
}

async function restoreSession(pin) {
  try {
    const res = await fetch("/api/auth/verify-pin", {
      method: "POST",
      headers: { "X-Admin-Pin": pin }
    });
    if (res.ok) {
      state.session = await res.json();
    } else {
      state.adminPin = "";
      state.session = null;
      localStorage.removeItem("shuttle_admin_pin");
    }
  } catch (_) { }
  syncAdminDateInput();
}

function updateHeaderUI() {
  document.getElementById("userNameLabel").textContent = state.userName || "Войти (ФИО + PIN)";
  const adminBtn = document.getElementById("adminToggleBtn");
  const drawerBtn = document.getElementById("adminDrawerBtn");
  const drawerStaffBtn = document.getElementById("drawerStaffBtn");
  const drawerRoleLabel = document.getElementById("drawerRoleLabel");
  const role = state.session ? state.session.role : "";
  const isAdminOrRec = role === "reception" || role === "superadmin";
  const hasDrawer = isAdminOrRec || role === "auditor";

  document.querySelectorAll(".drawer-admin-only").forEach(function (item) {
    item.style.display = isAdminOrRec ? "" : "none";
  });

  if (state.session) {
    adminBtn.classList.add("active-admin");
    adminBtn.textContent = "🔑 " + state.session.name + " (Выйти)";
    if (drawerBtn) drawerBtn.style.display = hasDrawer ? "inline-block" : "none";
    if (drawerStaffBtn) drawerStaffBtn.style.display = role === "superadmin" ? "flex" : "none";
    if (drawerRoleLabel) {
      const roleTitle = role === "superadmin" ? "Суперадмин"
        : role === "auditor" ? "Аудитор (Журнал)"
          : "Ресепшен";
      drawerRoleLabel.textContent = state.session.name + " · " + roleTitle;
    }
  } else {
    adminBtn.classList.remove("active-admin");
    adminBtn.textContent = "🔑 Вход";
    if (drawerBtn) drawerBtn.style.display = "none";
    if (drawerStaffBtn) drawerStaffBtn.style.display = "none";
    closeAdminDrawer();
  }
  updateStickyOffset();
  syncAdminDateInput();
}


function syncAdminDateInput() {
  const inp = document.getElementById("adminDateInput");
  if (inp) inp.value = state.selectedDate;
}

function openAdminDrawer() {
  document.getElementById("adminDrawerBackdrop").classList.add("open");
  document.getElementById("adminDrawer").classList.add("open");
}

function closeAdminDrawer() {
  const bd = document.getElementById("adminDrawerBackdrop");
  const dr = document.getElementById("adminDrawer");
  if (bd) bd.classList.remove("open");
  if (dr) dr.classList.remove("open");
}

function getShiftLockInfo(shiftGroup) {
  const now = new Date();
  const todayStr = formatLocalDate(now);
  const tom = new Date();
  tom.setDate(tom.getDate() + 1);
  const tomorrowStr = formatLocalDate(tom);

  const hour = now.getHours();

  if (state.selectedDate < todayStr) {
    return { closed: true, reason: "🔒 Рейс прошёл" };
  }

  if (state.selectedDate === todayStr) {
    if (shiftGroup.startsWith("evening_") && hour >= 17) {
      return { closed: true, reason: "🔒 Закрыто с 17:00" };
    }
    if (shiftGroup.startsWith("morning_")) {
      return { closed: true, reason: "🔒 Закрыто с 21:00 накануне" };
    }
  }

  if (state.selectedDate === tomorrowStr && shiftGroup.startsWith("morning_") && hour >= 21) {
    return { closed: true, reason: "🔒 Закрыто с 21:00" };
  }

  if (shiftGroup.startsWith("custom_")) {
    return { closed: true, reason: "🔒 Запись через ресепшен" };
  }

  return { closed: false, reason: "" };
}

function selectAdminDate(iso) {
  if (!iso) return;
  state.selectedDate = iso;
  renderDateBar();
  loadSchedule();
  closeAdminDrawer();
}

function renderDateBar() {
  const bar = document.getElementById("dateBar");
  bar.innerHTML = "";

  const isStaff = Boolean(state.session);
  const today = new Date();
  const todayIso = formatLocalDate(today);
  const days = ["Вс", "Пн", "Вт", "Ср", "Чт", "Пт", "Сб"];

  const addChip = (iso, label) => {
    const btn = el("button", "date-chip" + (iso === state.selectedDate ? " active" : ""), label);
    btn.onclick = function () {
      state.selectedDate = iso;
      renderDateBar();
      loadSchedule();
    };
    bar.appendChild(btn);
    syncAdminDateInput();
  };

  if (!isStaff) {
    // Обычный сотрудник — только вперёд: сегодня … +5
    for (let i = 0; i < 6; i++) {
      const d = new Date();
      d.setDate(d.getDate() + i);
      const iso = formatLocalDate(d);
      const ddmm = String(d.getDate()).padStart(2, "0") + "." + String(d.getMonth() + 1).padStart(2, "0");
      const label = i === 0 ? "Сегодня " + ddmm : i === 1 ? "Завтра " + ddmm : days[d.getDay()] + " " + ddmm;
      addChip(iso, label);
    }
  } else {
    // Staff — сегодня … +5, плюс, если выбранная дата вне этого диапазона, показываем её отдельным чипом
    const inRange = [];
    for (let i = 0; i < 6; i++) {
      const d = new Date();
      d.setDate(d.getDate() + i);
      const iso = formatLocalDate(d);
      inRange.push(iso);
      const ddmm = String(d.getDate()).padStart(2, "0") + "." + String(d.getMonth() + 1).padStart(2, "0");
      const label = i === 0 ? "Сегодня " + ddmm : i === 1 ? "Завтра " + ddmm : days[d.getDay()] + " " + ddmm;
      addChip(iso, label);
    }
    if (!inRange.includes(state.selectedDate)) {
      const [y, m, day] = state.selectedDate.split("-");
      addChip(state.selectedDate, `${day}.${m}.${y}`);
    }
  }
}

function switchMobileTab(tab) {
  state.mobileTab = tab;
  document.getElementById("tabMorning").classList.toggle("active", tab === "morning");
  document.getElementById("tabEvening").classList.toggle("active", tab === "evening");
  document.getElementById("colMorning").style.display = tab === "morning" ? "block" : "none";
  document.getElementById("colEvening").style.display = tab === "evening" ? "block" : "none";
}

async function loadSchedule() {
  try {
    const res = await fetch("/api/schedule?date=" + state.selectedDate);
    if (!res.ok) {
      showError("Ошибка API: HTTP " + res.status);
      return;
    }
    document.getElementById("errBox").style.display = "none";
    const data = await res.json();
    state.schedule = data;
    state.drivers = data.drivers || [];

    state.hasMorningBooking = false;
    state.hasEveningBooking = false;
    data.shifts.forEach(function (shift) {
      shift.slots.forEach(function (slot) {
        slot.bookings.forEach(function (b) {
          if ((state.employeeId && b.employee_id === state.employeeId) || b.device_token === state.deviceToken) {
            if (shift.period === "morning") state.hasMorningBooking = true;
            if (shift.period === "evening") state.hasEveningBooking = true;
          }
        });
      });
    });

    const morningEl = document.getElementById("morningContainer");
    const eveningEl = document.getElementById("eveningContainer");
    morningEl.innerHTML = "";
    eveningEl.innerHTML = "";

    data.shifts.forEach(function (shift) {
      const card = buildShiftCard(shift);
      if (shift.period === "morning") morningEl.appendChild(card);
      else eveningEl.appendChild(card);
    });
  } catch (e) {
    showError("Не удалось загрузить расписание: " + e.message);
  }
}

function buildShiftCard(shift) {
  const role = state.session ? state.session.role : "";
  const isAuditor = role === "auditor";
  const isStaff = Boolean(state.session) && !isAuditor;
  const isReceptionOrAdmin = isStaff && (role === "reception" || role === "superadmin");
  const lockInfo = getShiftLockInfo(shift.shift_group);
  const isClosed = lockInfo.closed;
  const alreadyBookedPeriod = shift.period === "morning"
    ? state.hasMorningBooking
    : state.hasEveningBooking;

  const todayStr = formatLocalDate(new Date());
  const isPast = state.selectedDate < todayStr;

  const card = el("div", "shift-card");
  const warn = shift.needs_extra_car;
  const badgeText = warn
    ? shift.total_passengers + " чел · Нужно " + shift.required_cars + " маш."
    : shift.total_passengers + "/4 чел · 1 машина";

  const isCustom = shift.shift_group.startsWith("custom_");
  const titleText = isCustom && shift.slots[0]
    ? "⭐ Доп. рейс · Выезд " + shift.slots[0].departure_time
    : (SHIFT_TITLES[shift.shift_group] || shift.shift_group);

  const header = el("div", "shift-header");
  header.appendChild(el("span", "shift-name", titleText));

  const rightHeader = el("div");
  rightHeader.style.display = "flex";
  rightHeader.style.alignItems = "center";
  rightHeader.style.gap = "6px";
  rightHeader.appendChild(el("span", "cap-badge" + (warn ? " warn" : ""), badgeText));

  if (isCustom && isReceptionOrAdmin && shift.slots[0] && !isPast) {
    const delSlotBtn = el("button", "mini-btn red", "🗑 Удалить рейс");
    delSlotBtn.onclick = function () { deleteCustomSlot(shift.slots[0].id); };
    rightHeader.appendChild(delSlotBtn);
  }
  header.appendChild(rightHeader);
  card.appendChild(header);

  const reqs = ((state.schedule && state.schedule.yago_requests) || []).filter(r => r.shift_group === shift.shift_group);
  reqs.forEach(req => {
    const alertBox = el("div", "");
    alertBox.style.cssText = "background:rgba(245,158,11,0.16); border:1px solid var(--amber); border-radius:10px; padding:8px 12px; margin-bottom:10px; display:flex; justify-content:space-between; align-items:center; gap:8px; font-size:13px;";
    alertBox.innerHTML = `<span>🚕 <b>${req.requested_by}</b> (${req.created_at_fmt}) запросил <b>${req.cars_needed} маш. Ya.Go</b>${req.note ? ": " + req.note : ""}</span>`;
        if (!isPast) {
      const btnWrap = el("div");
      btnWrap.style.display = "flex";
      btnWrap.style.gap = "6px";
      btnWrap.style.alignItems = "center";

      if (role === "reception" || role === "superadmin") {
        const okBtn = el("button", "mini-btn green", "✓ Заказано");
        okBtn.onclick = () => resolveYagoRequest(req.id);
        btnWrap.appendChild(okBtn);
      }

      const canDelete =
        role === "superadmin" ||
        (role === "driver" && state.session && req.requested_by === state.session.name);

      if (canDelete) {
        const delBtn = el("button", "mini-btn red", "✕");
        delBtn.title = "Удалить запрос";
        delBtn.onclick = () => deleteYagoRequest(req.id);
        btnWrap.appendChild(delBtn);
      }

      if (btnWrap.children.length > 0) {
        alertBox.appendChild(btnWrap);
      }
    }
    card.appendChild(alertBox);
  });

  if (role === "driver" && !isPast) {
    const driverBar = el("div", "");
    driverBar.style.marginBottom = "10px";
    const reqBtn = el("button", "mini-btn yago", "🚕 Нужна 2-я машина (Ya.Go)");
    reqBtn.onclick = () => requestYagoCar(shift.shift_group);
    driverBar.appendChild(reqBtn);
    card.appendChild(driverBar);
  }

  if (isStaff && !isPast && !warn && shift.slots.length > 1) {
    const shiftBar = el("div", "admin-bar");
    shiftBar.style.marginTop = "0";
    shiftBar.style.marginBottom = "12px";
    shiftBar.style.paddingTop = "0";
    shiftBar.style.borderTop = "none";

    if (state.session.role === "driver") {
      const assignedEverywhere = shift.slots.every(function (s) {
        return s.vehicles.some(function (v) {
          return v.driver_type === "driver" && v.title.startsWith(state.session.name + " ·");
        });
      });
      if (!assignedEverywhere) {
        const bothBtn = el("button", "mini-btn green", "⚡ Заберу оба направления (" + state.session.name + ")");
        bothBtn.onclick = function () { assignShiftBoth(shift.slots, state.session.staff_id, ""); };
        shiftBar.appendChild(bothBtn);
      }
    } else {
      state.drivers.forEach(function (drv) {
        const assignedEverywhere = shift.slots.every(function (s) {
          return s.vehicles.some(function (v) {
            return v.driver_type === "driver" && v.title.startsWith(drv.name + " ·");
          });
        });
        if (!assignedEverywhere) {
          const btn = el("button", "mini-btn", "⚡ " + drv.name + " (оба)");
          btn.onclick = function () { assignShiftBoth(shift.slots, drv.id, ""); };
          shiftBar.appendChild(btn);
        }
      });
      const yBothBtn = el("button", "mini-btn", "⚡ Такси (оба)");
      yBothBtn.onclick = function () { assignYandexBoth(shift.slots); };
      shiftBar.appendChild(yBothBtn);
    }

    if (shiftBar.children.length > 0) {
      card.appendChild(shiftBar);
    }
  }

  shift.slots.forEach(function (slot) {
    const box = el("div", "slot-box");

    const head = el("div", "slot-head");
    head.appendChild(el("span", "slot-time", slot.departure_time + " " + slot.direction));

    if (isPast) {
      const pastSpan = el("span", "edit-hint", "🔒 Прошедший рейс");
      head.appendChild(pastSpan);
    } else if (isAuditor) {
      // В режиме аудитора запись и правки полностью отключены
    } else if ((!alreadyBookedPeriod && !isClosed) || isReceptionOrAdmin) {
      const addBtn = el("button", "book-btn", "+ Записаться");
      addBtn.onclick = function () { bookSlot(slot.id); };
      head.appendChild(addBtn);
    } else if (isClosed && !isReceptionOrAdmin) {
      const lockSpan = el("span", "edit-hint", lockInfo.reason);
      head.appendChild(lockSpan);
    }

    box.appendChild(head);

    const hasYandexCarInSlot = slot.vehicles.some(function (v) {
      return v.driver_type === "yandex";
    });

    const list = el("ul", "passenger-list");
    if (slot.bookings.length === 0) {
      const empty = el("li", "", "Пока никого");
      empty.style.color = "var(--muted)";
      empty.style.fontSize = "13px";
      list.appendChild(empty);
    } else {
      slot.bookings.forEach(function (b, idx) {
        const isMine = (state.employeeId && b.employee_id === state.employeeId) || (b.device_token === state.deviceToken);
        const canEditThis = !isPast && !isAuditor && (isStaff || (isMine && !isClosed));
        const li = el("li", "passenger-item" + (isMine ? " mine" : ""));

        const textWrap = el("span");
        textWrap.appendChild(document.createTextNode((idx + 1) + ". "));
        const isReceptionAdded = b.display_text.endsWith(" [R]");
        const cleanName = isReceptionAdded ? b.display_text.slice(0, -4) : b.display_text;
        textWrap.appendChild(el("b", "", cleanName));
        if (isReceptionAdded) {
          const rBadge = el("span", "yago-badge", "R");
          rBadge.title = "Записан через ресепшен";
          rBadge.style.background = "rgba(56,189,248,0.18)";
          rBadge.style.color = "var(--accent)";
          rBadge.style.borderColor = "rgba(56,189,248,0.45)";
          textWrap.appendChild(rBadge);
        }

        if (b.booked_at) {
          textWrap.appendChild(el("span", "edit-hint", " · " + b.booked_at));
        }

        if (b.has_yandex_sms) {
          textWrap.appendChild(el("span", "yago-badge", "🚕 Ya.Go СМС"));

          if (!hasYandexCarInSlot) {
            const warnNote = el(
              "div",
              "",
              isStaff
                ? "⚠️ Укажите номер машины Яндекс Такси в слоте"
                : "🚕 Такси оформлено на ваш номер — впишите авто из СМС"
            );
            warnNote.style.color = "var(--amber)";
            warnNote.style.fontSize = "12px";
            warnNote.style.marginTop = "4px";
            textWrap.appendChild(warnNote);

            if (!isPast && isMine && !isStaff) {
              const addTaxiBtn = el("button", "mini-btn yago", "+ Вписать номер такси");
              addTaxiBtn.style.marginTop = "6px";
              addTaxiBtn.onclick = function (e) {
                e.stopPropagation();
                assignYandex(slot.id);
              };
              textWrap.appendChild(addTaxiBtn);
            }
          }
        }

        if (canEditThis) {
          textWrap.appendChild(el("span", "edit-hint", " (правка)"));
          textWrap.style.cursor = "pointer";
          textWrap.onclick = function () { editBooking(b.id, b.display_text); };
        }
        li.appendChild(textWrap);

        const rightActions = el("div");
        rightActions.style.display = "flex";
        rightActions.style.alignItems = "center";
        rightActions.style.gap = "8px";

        if (isReceptionOrAdmin && !isPast) {
          const smsBtn = el("button", "mini-btn" + (b.has_yandex_sms ? " yago" : ""), "Ya.Go");
          smsBtn.title = "Отметить получателя СМС Яндекс Такси";
          smsBtn.onclick = function () { toggleYandexSms(b.id); };
          rightActions.appendChild(smsBtn);
        }
        if (role === "driver" && !isPast) {
          const noShowBtn = el("button", "mini-btn red", "Не пришёл");
          noShowBtn.style.marginLeft = "6px";
          noShowBtn.onclick = () => reportNoShow(b.id, b.display_text);
          rightActions.appendChild(noShowBtn);
        }

        if (canEditThis) {
          const del = el("button", "del-btn", "✕");
          del.onclick = function () { deleteBooking(b.id); };
          rightActions.appendChild(del);
        }

        if (rightActions.children.length > 0) {
          li.appendChild(rightActions);
        }
        list.appendChild(li);
      });
    }
    box.appendChild(list);

    // === ИСПРАВЛЕНИЕ: isMyYandexSmsInSlot объявлена на уровне слота ===
    const isMyYandexSmsInSlot = slot.bookings.some(function (bk) {
      const mine = (state.employeeId && bk.employee_id === state.employeeId)
        || (bk.device_token === state.deviceToken);
      return mine && bk.has_yandex_sms;
    });

    if (slot.vehicles.length > 0) {
      const vWrap = el("div", "vehicles-wrap");
      slot.vehicles.forEach(function (v) {
        const arrived = v.status === "arrived";
        const departed = v.status === "departed";
        const vEl = el("div", "vehicle-tag" + (arrived ? " arrived" : departed ? " departed" : ""));

        const left = el("div");
        left.appendChild(el("b", "", "🚗 " + v.title));
        if (v.details) {
          const det = el("div", "", v.details);
          det.style.color = "var(--muted)";
          det.style.fontSize = "12px";
          left.appendChild(det);
        }
        if (v.parking_note) {
          const note = el("div", "", "📍 " + v.parking_note);
          note.style.color = departed ? "var(--muted)" : "var(--green)";
          note.style.fontSize = "12px";
          left.appendChild(note);
        }
        if (!departed && !isPast) {
          const waitNote = el("div", "", "⏱ Ожидание 3 мин. после времени выезда");
          waitNote.style.color = "var(--amber)";
          waitNote.style.fontSize = "11.5px";
          waitNote.style.marginTop = "2px";
          left.appendChild(waitNote);
        }
        vEl.appendChild(left);

        const right = el("div");
        right.style.display = "flex";
        right.style.alignItems = "center";
        right.style.gap = "6px";
        const statusClass = "status-pill" + (arrived ? " arrived" : departed ? " departed" : "");
        const statusLabel = departed
          ? ("🚀 УЕХАЛ" + (v.updated_at_fmt ? " · " + v.updated_at_fmt : ""))
          : arrived ? "📍 НА МЕСТЕ" : "Назначен";
        right.appendChild(el("span", statusClass, statusLabel));

        const canManageThisVehicle = isStaff && (
          state.session.role !== "driver" ||
          (v.driver_type === "driver" && v.title.startsWith(state.session.name + " ·"))
        );
        const isMyYandex = v.driver_type === "yandex" && isMyYandexSmsInSlot;
        const canMarkStatus = !isPast && (canManageThisVehicle || isMyYandex);

        if (canMarkStatus) {
          if (v.driver_type === "yandex") {
            const editVehBtn = el("button", "mini-btn", "✎");
            editVehBtn.title = "Изменить данные такси";
            editVehBtn.onclick = function () { editVehicleDetails(v.id, v.details); };
            right.appendChild(editVehBtn);
          }
          if (!arrived && !departed) {
            const arrBtn = el("button", "mini-btn green", "На месте");
            arrBtn.onclick = function () { markArrived(v.id); };
            right.appendChild(arrBtn);
          }
          if (arrived) {
            const depBtn = el("button", "mini-btn departed", "🏁 Уехал");
            depBtn.onclick = function () { markDeparted(v.id); };
            right.appendChild(depBtn);
          }
          // Крестик — только для staff/водителя, не для сотрудника с Ya.Go СМС
          if (canManageThisVehicle) {
            const rmBtn = el("button", "mini-btn red", "✕");
            rmBtn.onclick = function () { removeVehicle(v.id); };
            right.appendChild(rmBtn);
          }
        }

        vEl.appendChild(right);
        vWrap.appendChild(vEl);
      });
      box.appendChild(vWrap);
    }

    if (isStaff && !isPast) {
      const adminBar = el("div", "admin-bar");
      if (state.session.role === "driver") {
        const alreadyMe = slot.vehicles.some(function (v) {
          return v.driver_type === "driver" && v.title.startsWith(state.session.name + " ·");
        });
        if (!alreadyMe) {
          const selfBtn = el("button", "mini-btn green", "+ Заберу сам (" + state.session.name + ")");
          selfBtn.onclick = function () { assignVehicle(slot.id, state.session.staff_id, ""); };
          adminBar.appendChild(selfBtn);
        }
      } else {
        state.drivers.forEach(function (drv) {
          const alreadyDrv = slot.vehicles.some(function (v) {
            return v.driver_type === "driver" && v.title.startsWith(drv.name + " ·");
          });
          if (!alreadyDrv) {
            const btnLabel = "+ " + drv.name + (drv.car_model ? " (" + drv.car_model + ")" : "");
            const drvBtn = el("button", "mini-btn", btnLabel);
            drvBtn.onclick = function () { assignVehicle(slot.id, drv.id, ""); };
            adminBar.appendChild(drvBtn);
          }
        });
        const yBtn = el("button", "mini-btn", "+ Яндекс Такси");
        yBtn.onclick = function () { assignYandex(slot.id); };
        adminBar.appendChild(yBtn);
      }
      if (adminBar.children.length > 0) {
        box.appendChild(adminBar);
      }
    }

    card.appendChild(box);
  });

  return card;
}
async function bookSlot(slotId) {
  const isReceptionOrAdmin = state.session && (state.session.role === "reception" || state.session.role === "superadmin");
  let nameToBook = state.userName;

  if (isReceptionOrAdmin) {
    const entered = prompt("Введите фамилию сотрудника для записи (или оставьте свою):", state.userName);
    if (entered === null || !entered.trim()) return;
    nameToBook = entered.trim();
  } else if (!nameToBook || !state.employeePin) {
    openNameModal();
    return;
  }

  const res = await fetch("/api/bookings", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Admin-Pin": state.adminPin
    },
    body: JSON.stringify({
      slot_id: slotId,
      display_text: nameToBook,
      device_token: state.deviceToken,
      employee_id: state.employeeId,
      employee_pin: state.employeePin
    })
  });

  if (res.status === 423) {
    alert("Запись на этот рейс уже закрыта (на вечер 18:30, 22:10, 23:00 — до 17:00, на завтрашнее утро — до 21:00). Обратитесь на ресепшен.");
  } else if (res.status === 409) {
    alert("Вы уже записаны на другой рейс в это время суток. Сначала отмените текущую запись (✕).");
  }

  loadSchedule();
}

async function editBooking(id, currentText) {
  const next = prompt("Изменить запись (например, дописать «до Горской»):", currentText);
  if (!next || next.trim() === currentText) return;
  await fetch("/api/bookings/" + id, {
    method: "PATCH",
    headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
    body: JSON.stringify({
      display_text: next.trim(),
      device_token: state.deviceToken,
      employee_id: state.employeeId,
      employee_pin: state.employeePin
    })
  });
  loadSchedule();
}

async function deleteBooking(id) {
  let noPenalty = false;
  if (state.session && (state.session.role === "reception" || state.session.role === "superadmin")) {
    const mode = prompt(
      "Удалить пассажира?\n" +
      "1 — Обычное удаление (если до выезда < 1 часа — попадёт в журнал со штрафом)\n" +
      "2 — Уважительная причина (БЕЗ штрафа)",
      "1"
    );
    if (mode === null) return;
    if (mode.trim() === "2") noPenalty = true;
  } else {
    if (!confirm("Снять вашу запись с этого рейса?")) return;
  }

  await fetch("/api/bookings/" + id, {
    method: "DELETE",
    headers: { "Content-Type": "application/json", ...authHeaders() },
    body: JSON.stringify({
      device_token: state.deviceToken,
      employee_id: state.employeeId,
      employee_pin: state.employeePin,
      no_penalty: noPenalty
    })
  });
  await loadSchedule();
}

async function assignVehicle(slotId, driverId, customDetails) {
  await fetch("/api/admin/vehicles", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
    body: JSON.stringify({
      slot_id: slotId,
      driver_id: driverId,
      custom_details: customDetails || "",
      employee_id: state.employeeId,
      employee_pin: state.employeePin,
      device_token: state.deviceToken
    })
  });
  loadSchedule();
}

async function assignShiftBoth(slots, driverId, customDetails) {
  for (let i = 0; i < slots.length; i++) {
    await fetch("/api/admin/vehicles", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
      body: JSON.stringify({
        slot_id: slots[i].id,
        driver_id: driverId,
        custom_details: customDetails || ""
      })
    });
  }
  loadSchedule();
}

function assignYandexBoth(slots) {
  const info = prompt("Введите номер машины (на оба направления):", "");
  if (info === null) return;
  assignShiftBoth(slots, null, info.trim());
}

function assignYandex(slotId) {
  const info = prompt("Введите номер машины Яндекс Такси:", "");
  if (info === null) return;
  assignVehicle(slotId, null, info.trim());
}

async function markArrived(vehicleId) {
  await fetch("/api/admin/vehicles/" + vehicleId, {
    method: "PATCH",
    headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
    body: JSON.stringify({
      status: "arrived",
      employee_id: state.employeeId,
      employee_pin: state.employeePin,
      device_token: state.deviceToken
    })
  });
  loadSchedule();
}

async function markDeparted(vehicleId) {
  await fetch("/api/admin/vehicles/" + vehicleId, {
    method: "PATCH",
    headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
    body: JSON.stringify({
      status: "departed",
      employee_id: state.employeeId,
      employee_pin: state.employeePin,
      device_token: state.deviceToken
    })
  });
  loadSchedule();
}

async function removeVehicle(vehicleId) {
  await fetch("/api/admin/vehicles/" + vehicleId, {
    method: "DELETE",
    headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin }
  });
  loadSchedule();
}

function openNameModal() {
  document.getElementById("nameInput").value = state.userName;
  document.getElementById("empPinInput").value = state.employeePin;
  document.getElementById("nameModal").classList.add("open");
}

async function saveUserName() {
  const fullName = document.getElementById("nameInput").value.trim();
  const pinCode = document.getElementById("empPinInput").value.trim();
  if (!fullName || !pinCode) {
    alert("Укажите ФИО и PIN-код");
    return;
  }

  const res = await fetch("/api/employee/auth", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ full_name: fullName, pin_code: pinCode })
  });

  if (res.status === 401) {
    alert("Эта фамилия уже зарегистрирована с другим PIN-кодом. Если забыли PIN — обратитесь на ресепшен.");
    return;
  }
  if (!res.ok) {
    alert("Ошибка входа: HTTP " + res.status);
    return;
  }

  const data = await res.json();
  state.employeeId = data.id;
  state.userName = data.full_name;
  state.employeePin = data.pin_code;

  localStorage.setItem("shuttle_employee_id", String(data.id));
  localStorage.setItem("shuttle_user_name", data.full_name);
  localStorage.setItem("shuttle_employee_pin", data.pin_code);

  updateHeaderUI();
  closeModal("nameModal");
  loadSchedule();
  initWebPush();
}

function toggleAdminMode() {
  if (state.session) {
    state.session = null;
    state.adminPin = "";
    localStorage.removeItem("shuttle_admin_pin");
    updateHeaderUI();
    loadSchedule();
  } else {
    document.getElementById("pinInput").value = "";
    document.getElementById("pinModal").classList.add("open");
  }
}

async function verifyPin() {
  const pin = document.getElementById("pinInput").value.trim();
  const res = await fetch("/api/auth/verify-pin", {
    method: "POST",
    headers: { "X-Admin-Pin": pin }
  });
  if (res.ok) {
    state.adminPin = pin;
    state.session = await res.json();
    localStorage.setItem("shuttle_admin_pin", pin);
    closeModal("pinModal");
    updateHeaderUI();
    loadSchedule();
    syncAdminDateInput();
    if (state.session.role === "auditor") {
      openLogsModal();
    }
  } else {
    alert("Неверный PIN-код");
  }
}

let editingStaffId = null;

function toggleCarFields() {
  const role = document.getElementById("staffRoleSelect").value;
  document.getElementById("carFields").style.display = role === "driver" ? "block" : "none";
}

function resetStaffForm() {
  editingStaffId = null;
  document.getElementById("staffRoleSelect").value = "driver";
  document.getElementById("staffNameInput").value = "";
  document.getElementById("staffCarInput").value = "";
  document.getElementById("staffPlateInput").value = "";
  document.getElementById("staffPinInput").value = "";
  document.getElementById("saveStaffBtn").textContent = "+ Добавить";
  document.getElementById("cancelEditStaffBtn").style.display = "none";
  toggleCarFields();
}

async function openStaffModal() {
  resetStaffForm();
  document.getElementById("staffModal").classList.add("open");
  await loadStaffList();
}

function startEditStaff(item) {
  editingStaffId = item.id;
  document.getElementById("staffRoleSelect").value = item.role;
  document.getElementById("staffNameInput").value = item.name;
  document.getElementById("staffCarInput").value = item.car_model || "";
  document.getElementById("staffPlateInput").value = item.plate_number || "";
  document.getElementById("staffPinInput").value = item.pin_code;
  document.getElementById("saveStaffBtn").textContent = "💾 Сохранить изменения";
  document.getElementById("cancelEditStaffBtn").style.display = "inline-block";
  toggleCarFields();
}

async function loadStaffList() {
  const res = await fetch("/api/superadmin/staff", {
    headers: { "X-Admin-Pin": state.adminPin }
  });
  if (!res.ok) return;
  const list = await res.json();
  const box = document.getElementById("staffListContainer");
  box.innerHTML = "";
  list.forEach(function (item) {
    const row = el("div", "staff-row");
    const info = el("div");
    const roleIcon = item.role === "driver" ? "🚗" : item.role === "auditor" ? "📊" : "🛎";
    const carText = item.car_model ? " · " + item.car_model + " " + item.plate_number : "";
    info.appendChild(el("b", "", roleIcon + " " + item.name + carText));
    const pinSub = el("div", "", "PIN: " + item.pin_code);
    pinSub.style.color = "var(--amber)";
    pinSub.style.fontSize = "12px";
    info.appendChild(pinSub);
    row.appendChild(info);

    const actions = el("div");
    actions.style.display = "flex";
    actions.style.gap = "6px";

    const editBtn = el("button", "mini-btn", "✎");
    editBtn.title = "Изменить";
    editBtn.onclick = function () { startEditStaff(item); };
    actions.appendChild(editBtn);

    const del = el("button", "mini-btn red", "✕");
    del.title = "Удалить";
    del.onclick = async function () {
      if (!confirm("Удалить " + item.name + "?")) return;
      await fetch("/api/superadmin/staff/" + item.id, {
        method: "DELETE",
        headers: { "X-Admin-Pin": state.adminPin }
      });
      if (editingStaffId === item.id) resetStaffForm();
      await loadStaffList();
      await loadSchedule();
    };
    actions.appendChild(del);

    row.appendChild(actions);
    box.appendChild(row);
  });
}

async function saveStaff() {
  const role = document.getElementById("staffRoleSelect").value;
  const name = document.getElementById("staffNameInput").value.trim();
  const car_model = document.getElementById("staffCarInput").value.trim();
  const plate_number = document.getElementById("staffPlateInput").value.trim();
  const pin_code = document.getElementById("staffPinInput").value.trim();

  if (!name || !pin_code) {
    alert("Укажите имя и PIN-код");
    return;
  }

  const url = editingStaffId
    ? "/api/superadmin/staff/" + editingStaffId
    : "/api/superadmin/staff";
  const method = editingStaffId ? "PATCH" : "POST";

  const res = await fetch(url, {
    method: method,
    headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
    body: JSON.stringify({ role, name, car_model, plate_number, pin_code })
  });

  if (res.status === 409) {
    alert("Такой PIN-код уже используется, задайте другой");
    return;
  }
  if (!res.ok) {
    alert("Ошибка сохранения (проверьте, что PIN не совпадает с мастер-PIN)");
    return;
  }

  resetStaffForm();
  await loadStaffList();
  await loadSchedule();
}

async function editStaffItem(item) {
  const name = prompt("Имя:", item.name);
  if (name === null || !name.trim()) return;

  let car_model = item.car_model;
  let plate_number = item.plate_number;
  if (item.role === "driver") {
    const c = prompt("Автомобиль:", item.car_model);
    if (c === null) return;
    const p = prompt("Госномер:", item.plate_number);
    if (p === null) return;
    car_model = c.trim();
    plate_number = p.trim();
  }

  const pin_code = prompt("PIN-код:", item.pin_code);
  if (pin_code === null || !pin_code.trim()) return;

  const res = await fetch("/api/superadmin/staff/" + item.id, {
    method: "PATCH",
    headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
    body: JSON.stringify({
      role: item.role,
      name: name.trim(),
      car_model,
      plate_number,
      pin_code: pin_code.trim()
    })
  });

  if (res.status === 409) {
    alert("Этот PIN уже занят другим сотрудником");
    return;
  }
  if (!res.ok) {
    alert("Не удалось сохранить изменения");
    return;
  }

  await loadStaffList();
  await loadSchedule();
}

async function addStaff() {
  const role = document.getElementById("staffRoleSelect").value;
  const name = document.getElementById("staffNameInput").value.trim();
  const car_model = document.getElementById("staffCarInput").value.trim();
  const plate_number = document.getElementById("staffPlateInput").value.trim();
  const pin_code = document.getElementById("staffPinInput").value.trim();

  if (!name || !pin_code) {
    alert("Укажите имя и PIN-код");
    return;
  }

  const res = await fetch("/api/superadmin/staff", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
    body: JSON.stringify({ role, name, car_model, plate_number, pin_code })
  });

  if (res.status === 409) {
    alert("Такой PIN-код уже используется, задайте другой");
    return;
  }
  if (!res.ok) {
    alert("Ошибка добавления (проверьте, что PIN не совпадает с мастер-PIN)");
    return;
  }

  document.getElementById("staffNameInput").value = "";
  document.getElementById("staffCarInput").value = "";
  document.getElementById("staffPlateInput").value = "";
  document.getElementById("staffPinInput").value = "";
  await loadStaffList();
  await loadSchedule();
}

function closeModal(id) {
  document.getElementById(id).classList.remove("open");
}
function openModal(id) {
  document.getElementById(id).classList.add("open");
}

function connectWebSocket() {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  const ws = new WebSocket(proto + "//" + location.host + "/ws");
  const dot = document.getElementById("wsDot");
  ws.onopen = function () { dot.classList.add("online"); };
  ws.onmessage = function () { loadSchedule(); };
  ws.onclose = function () {
    dot.classList.remove("online");
    setTimeout(connectWebSocket, 3000);
  };
}

async function toggleYandexSms(bookingId) {
  await fetch("/api/admin/bookings/" + bookingId + "/yandex-sms", {
    method: "POST",
    headers: { "X-Admin-Pin": state.adminPin }
  });
  loadSchedule();
}

async function editVehicleDetails(vehicleId, currentDetails) {
  const next = prompt("Изменить данные Яндекс Такси (марка, номер, телефон):", currentDetails);
  if (next === null) return;
  try {
    const res = await fetch("/api/admin/vehicles/" + vehicleId + "/details", {
      method: "PATCH",
      headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
      body: JSON.stringify({
        details: next.trim(),
        employee_id: state.employeeId,
        employee_pin: state.employeePin,
        device_token: state.deviceToken
      })
    });
    if (!res.ok) {
      alert("Ошибка редактирования такси: HTTP " + res.status);
      return;
    }
    loadSchedule();
  } catch (e) {
    alert("Ошибка сети: " + e.message);
  }
}

let manualModalShifts = [];

async function openManualBookModal() {
  document.getElementById("mbDateInput").value = state.selectedDate;
  document.getElementById("mbNameInput").value = "";
  document.getElementById("manualBookModal").classList.add("open");
  await loadSlotsForManualModal();
}

async function loadSlotsForManualModal() {
  const d = document.getElementById("mbDateInput").value;
  if (!d) return;
  const res = await fetch("/api/schedule?date=" + d);
  if (!res.ok) return;
  const data = await res.json();
  manualModalShifts = data.shifts || [];
  filterManualSlots();
}

function filterManualSlots() {
  const period = document.getElementById("mbPeriodSelect").value;
  const sel = document.getElementById("mbSlotSelect");
  sel.innerHTML = "";
  manualModalShifts.forEach(function (sh) {
    if (sh.period !== period) return;
    sh.slots.forEach(function (sl) {
      const opt = document.createElement("option");
      opt.value = sl.id;
      opt.textContent = sl.departure_time + " " + sl.direction + " (" + sl.bookings.length + " чел.)";
      sel.appendChild(opt);
    });
  });
}

async function submitManualBook() {
  const slotId = parseInt(document.getElementById("mbSlotSelect").value, 10);
  const name = document.getElementById("mbNameInput").value.trim();
  const chosenDate = document.getElementById("mbDateInput").value;
  if (!slotId || !name) {
    alert("Выберите рейс и введите фамилию");
    return;
  }
  const res = await fetch("/api/bookings", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
    body: JSON.stringify({
      slot_id: slotId,
      display_text: name,
      device_token: state.deviceToken
    })
  });
  if (!res.ok) {
    alert("Ошибка добавления: HTTP " + res.status);
    return;
  }
  closeModal("manualBookModal");
  if (chosenDate) {
    state.selectedDate = chosenDate;
    renderDateBar();
  }
  loadSchedule();
}

let editingEmpId = null;

function resetEmpForm() {
  editingEmpId = null;
  document.getElementById("empAdminNameInput").value = "";
  document.getElementById("empAdminPinInput").value = "";
  document.getElementById("saveEmpBtn").textContent = "+ Добавить";
  document.getElementById("cancelEditEmpBtn").style.display = "none";
}

async function openEmployeesModal() {
  resetEmpForm();
  document.getElementById("employeesModal").classList.add("open");
  await loadEmployeesList();
}

function startEditEmp(item) {
  editingEmpId = item.id;
  document.getElementById("empAdminNameInput").value = item.full_name;
  document.getElementById("empAdminPinInput").value = item.pin_code;
  document.getElementById("saveEmpBtn").textContent = "💾 Сохранить";
  document.getElementById("cancelEditEmpBtn").style.display = "inline-block";
}

async function loadEmployeesList() {
  const res = await fetch("/api/superadmin/employees", {
    headers: { "X-Admin-Pin": state.adminPin }
  });
  if (!res.ok) return;
  const list = await res.json();
  const box = document.getElementById("empListContainer");
  box.innerHTML = "";
  list.forEach(function (item) {
    const row = el("div", "staff-row");
    const info = el("div");
    info.appendChild(el("b", "", "👤 " + item.full_name));
    const pinSub = el("div", "", "PIN: " + item.pin_code);
    pinSub.style.color = "var(--amber)";
    pinSub.style.fontSize = "12px";
    info.appendChild(pinSub);
    row.appendChild(info);

    const actions = el("div");
    actions.style.display = "flex";
    actions.style.gap = "6px";

    const editBtn = el("button", "mini-btn", "✎");
    editBtn.onclick = function () { startEditEmp(item); };
    actions.appendChild(editBtn);

    const del = el("button", "mini-btn red", "✕");
    del.onclick = async function () {
      if (!confirm("Удалить сотрудника " + item.full_name + "?")) return;
      await fetch("/api/superadmin/employees/" + item.id, {
        method: "DELETE",
        headers: { "X-Admin-Pin": state.adminPin }
      });
      if (editingEmpId === item.id) resetEmpForm();
      await loadEmployeesList();
    };
    actions.appendChild(del);

    row.appendChild(actions);
    box.appendChild(row);
  });
}

async function saveEmployeeAdmin() {
  const full_name = document.getElementById("empAdminNameInput").value.trim();
  const pin_code = document.getElementById("empAdminPinInput").value.trim();
  if (!full_name || !pin_code) {
    alert("Укажите ФИО и PIN-код");
    return;
  }

  const url = editingEmpId
    ? "/api/superadmin/employees/" + editingEmpId
    : "/api/superadmin/employees";
  const method = editingEmpId ? "PATCH" : "POST";

  const res = await fetch(url, {
    method: method,
    headers: { "Content-Type": "application/json", "X-Admin-Pin": state.adminPin },
    body: JSON.stringify({ full_name, pin_code })
  });

  if (res.status === 409) {
    alert("Сотрудник с таким ФИО уже есть в базе");
    return;
  }
  if (!res.ok) {
    alert("Ошибка сохранения сотрудника");
    return;
  }

  resetEmpForm();
  await loadEmployeesList();
}

function applyTheme(theme) {
  document.documentElement.setAttribute("data-theme", theme);
  const btn = document.getElementById("themeToggleBtn");
  if (btn) btn.textContent = theme === "light" ? "🌙" : "☀️";
}

function initTheme() {
  const saved = localStorage.getItem("shuttle_theme");
  if (saved) {
    applyTheme(saved);
  } else {
    const prefersLight = window.matchMedia && window.matchMedia("(prefers-color-scheme: light)").matches;
    applyTheme(prefersLight ? "light" : "dark");
  }
}

function toggleTheme() {
  const current = document.documentElement.getAttribute("data-theme") || "dark";
  const next = current === "light" ? "dark" : "light";
  localStorage.setItem("shuttle_theme", next);
  applyTheme(next);
}

async function requestYagoCar(shiftGroup) {
  const note = prompt("Комментарий для ресепшена (например: сменщик на выходном, нужно 1 такси):", "");
  if (note === null) return;
  const res = await fetch("/api/driver/yago-request", {
    method: "POST",
    headers: { "Content-Type": "application/json", ...authHeaders() },
    body: JSON.stringify({
      ride_date: state.selectedDate,
      shift_group: shiftGroup,
      cars_needed: 1,
      note: note
    })
  });
  if (res.ok) {
    alert("Запрос на 2-ю машину Ya.Go отправлен на ресепшен!");
    await loadSchedule();
  }
}

async function resolveYagoRequest(id) {
  await fetch(`/api/driver/yago-request/${id}/resolve`, {
    method: "POST",
    headers: authHeaders()
  });
  await loadSchedule();
}

async function deleteYagoRequest(id) {
  if (!confirm("Удалить запрос на 2-ю машину Ya.Go?")) return;
  const res = await fetch("/api/driver/yago-request/" + id, {
    method: "DELETE",
    headers: authHeaders()
  });
  if (res.ok) {
    await loadSchedule();
  } else if (res.status === 403) {
    alert("Удалять можно только свой запрос");
  } else {
    alert("Не удалось удалить запрос: HTTP " + res.status);
  }
}

async function reportNoShow(bookingId, empName) {
  if (!confirm(`Зафиксировать неявку пассажира «${empName}» (ожидание 3 мин. истекло)?`)) return;
  const res = await fetch("/api/driver/no-show", {
    method: "POST",
    headers: { "Content-Type": "application/json", ...authHeaders() },
    body: JSON.stringify({ booking_id: bookingId })
  });
  if (res.ok) alert("Неявка зафиксирована в журнале.");
}

function openLogsModal() {
  const today = formatLocalDate(new Date());
  const dFrom = new Date();
  dFrom.setDate(dFrom.getDate() - 14);
  document.getElementById("logDateFrom").value = formatLocalDate(dFrom);
  document.getElementById("logDateTo").value = today;
  openModal("logsModal");
  loadLogs();
}

function buildLogsQuery() {
  const p = new URLSearchParams();
  const df = document.getElementById("logDateFrom").value;
  const dt = document.getElementById("logDateTo").value;
  const ev = document.getElementById("logEventType").value;
  const q = document.getElementById("logSearchInput").value.trim();
  if (df) p.set("date_from", df);
  if (dt) p.set("date_to", dt);
  if (ev) p.set("event_type", ev);
  if (q) p.set("driver_name", q);
  return p.toString();
}

async function loadLogs() {
  const res = await fetch("/api/admin/logs?" + buildLogsQuery(), { headers: authHeaders() });
  if (!res.ok) return;
  const data = await res.json();

  const sumEl = document.getElementById("logsSummary");
  let badges = `<span class="cap-badge">🚕 Вызовов Ya.Go: <b>${data.yago_count}</b></span>
                <span class="cap-badge warn">⚠️ Поздних отмен / неявок: <b>${data.penalty_count}</b></span>`;
  for (const [drv, [trips, pax]] of Object.entries(data.driver_stats || {})) {
    badges += `<span class="cap-badge">🚗 ${drv}: <b>${trips}</b> рейсов (${pax} чел.)</span>`;
  }
  sumEl.innerHTML = badges;

  const wrap = document.getElementById("logsTableWrap");
  if (!data.logs.length) {
    wrap.innerHTML = `<div style="color:var(--muted); font-size:13px;">Записей за выбранный период пока нет.</div>`;
    return;
  }

  const labels = {
    driver_trip: "🚗 Рейс водителя",
    yago_taxi: "🚕 Яндекс Такси",
    yago_request: "📢 Запрос 2-й Ya.Go",
    late_cancel: "⏱ Поздняя отмена (<1ч)",
    no_show: "❌ Неявка на посадку"
  };

  wrap.innerHTML = data.logs.map(r => {
    const dt = new Date(r.created_at).toLocaleString("ru-RU");
    const who = r.employee_name || r.driver_name || "";
    const pen = r.is_penalty ? `<span style="color:var(--red); font-weight:700;">[ШТРАФ]</span> ` : "";
    return `<div class="staff-row" style="flex-direction:column; align-items:flex-start; gap:4px;">
      <div style="display:flex; justify-content:space-between; width:100%;">
        <span>${pen}<b>${labels[r.event_type] || r.event_type}</b> · ${r.ride_date} (${r.slot_time} ${r.direction})</span>
        <span style="color:var(--muted); font-size:11.5px;">Запись: ${dt}</span>
      </div>
      <div style="font-size:12.5px; color:var(--muted);">
        ${who ? `Участник: <b>${who}</b> · ` : ""}${r.passengers_count ? `Пассажиров: ${r.passengers_count} (${r.passengers_list}) · ` : ""}${r.notes || ""} <i style="opacity:0.75;">(записал: ${r.recorded_by})</i>
      </div>
    </div>`;
  }).join("");
}

async function downloadLogsCsv() {
  const res = await fetch("/api/admin/logs/export.csv?" + buildLogsQuery(), { headers: authHeaders() });
  if (!res.ok) return alert("Ошибка выгрузки отчёта");
  const blob = await res.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = "skataxi_logs_" + new Date().toISOString().slice(0, 10) + ".xlsx";
  a.click();
  URL.revokeObjectURL(url);
}

let deferredInstallPrompt = null;

if ("serviceWorker" in navigator) {
  navigator.serviceWorker.register("/sw.js").catch(() => { });
}

window.addEventListener("beforeinstallprompt", (e) => {
  e.preventDefault();
  deferredInstallPrompt = e;
  const btn = document.getElementById("pwaInstallBtn");
  if (btn) btn.style.display = "inline-block";
});

async function installPwaApp() {
  if (!deferredInstallPrompt) return;
  deferredInstallPrompt.prompt();
  const { outcome } = await deferredInstallPrompt.userChoice;
  if (outcome === "accepted") {
    const btn = document.getElementById("pwaInstallBtn");
    if (btn) btn.style.display = "none";
  }
  deferredInstallPrompt = null;
}

function openCustomSlotModal() {
  document.getElementById("csDate").value = state.selectedDate;
  document.getElementById("csTime").value = "08:30";
  document.getElementById("csDirection").value = "";
  document.getElementById("csPassenger").value = "";
  openModal("customSlotModal");
}

async function submitCustomSlot() {
  const ride_date = document.getElementById("csDate").value;
  const departure_time = document.getElementById("csTime").value.trim();
  const direction = document.getElementById("csDirection").value.trim();
  const passenger_name = document.getElementById("csPassenger").value.trim();

  if (!ride_date || !departure_time || !direction) {
    alert("Укажите дату, время выезда и маршрут");
    return;
  }

  const res = await fetch("/api/admin/slots", {
    method: "POST",
    headers: { "Content-Type": "application/json", ...authHeaders() },
    body: JSON.stringify({
      ride_date,
      departure_time,
      direction,
      passenger_name: passenger_name || null,
      device_token: state.deviceToken
    })
  });

  if (!res.ok) {
    alert("Ошибка создания доп. рейса: HTTP " + res.status);
    return;
  }

  closeModal("customSlotModal");
  state.selectedDate = ride_date;
  renderDateBar();
  await loadSchedule();
}

async function deleteCustomSlot(slotId) {
  if (!confirm("Удалить этот дополнительный рейс вместе со всеми записями в нём?")) return;
  const res = await fetch("/api/admin/slots/" + slotId, {
    method: "DELETE",
    headers: authHeaders()
  });
  if (res.ok) {
    await loadSchedule();
  } else {
    alert("Не удалось удалить рейс");
  }
}

function urlBase64ToUint8Array(base64String) {
  const padding = "=".repeat((4 - (base64String.length % 4)) % 4);
  const base64 = (base64String + padding).replace(/-/g, "+").replace(/_/g, "/");
  const raw = atob(base64);
  const arr = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) arr[i] = raw.charCodeAt(i);
  return arr;
}

async function initWebPush() {
  if (!("serviceWorker" in navigator) || !("PushManager" in window)) return;
  if (Notification.permission === "denied") return;

  try {
    const reg = await navigator.serviceWorker.ready;

    let perm = Notification.permission;
    if (perm === "default") {
      perm = await Notification.requestPermission();
    }
    if (perm !== "granted") return;

    const keyRes = await fetch("/api/push/public-key");
    if (!keyRes.ok) return;
    const keyData = await keyRes.json();
    const publicKey = keyData.publicKey;
    if (!publicKey) return;

    let sub = await reg.pushManager.getSubscription();
    if (!sub) {
      sub = await reg.pushManager.subscribe({
        userVisibleOnly: true,
        applicationServerKey: urlBase64ToUint8Array(publicKey)
      });
    }

    await fetch("/api/push/subscribe", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        subscription: sub.toJSON(),
        employee_id: state.employeeId,
        device_token: state.deviceToken
      })
    });
  } catch (e) {
    console.warn("web push subscribe failed:", e);
  }
}

init();
