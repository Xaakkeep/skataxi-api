use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, patch, post},
    Json, Router,
};
use chrono::{Duration, Local, NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};
use sqlx::{postgres::PgPoolOptions, FromRow, PgPool};
use std::{collections::BTreeMap, env, sync::Arc};
use tokio::sync::broadcast;
use tower_http::{cors::CorsLayer, services::ServeDir};
use uuid::Uuid;

struct AppState {
    db: PgPool,
    master_pin: String,
    tx: broadcast::Sender<String>,
}

#[derive(Clone, Serialize)]
struct AuthSession {
    role: String, // "superadmin" | "reception" | "driver"
    staff_id: Option<i32>,
    name: String,
    car_info: String,
}

#[derive(Deserialize)]
struct DateQuery {
    date: Option<NaiveDate>,
}

#[derive(Serialize)]
struct ScheduleResponse {
    date: NaiveDate,
    shifts: Vec<ShiftGroupDto>,
    drivers: Vec<PublicDriverDto>,
}

#[derive(Serialize, FromRow)]
struct PublicDriverDto {
    id: i32,
    name: String,
    car_model: String,
    plate_number: String,
}

#[derive(Serialize, FromRow)]
struct StaffFullDto {
    id: i32,
    role: String,
    name: String,
    car_model: String,
    plate_number: String,
    pin_code: String,
}

#[derive(Deserialize)]
struct CreateStaffReq {
    role: String, // "driver" | "reception"
    name: String,
    car_model: Option<String>,
    plate_number: Option<String>,
    pin_code: String,
}

#[derive(Serialize, FromRow)]
struct EmployeeDto {
    id: i32,
    full_name: String,
    pin_code: String,
}

#[derive(Deserialize)]
struct EmployeeAuthReq {
    full_name: String,
    pin_code: String,
}

#[derive(Serialize)]
struct EmployeeAuthResp {
    id: i32,
    full_name: String,
    pin_code: String,
}

#[derive(Serialize)]
struct ShiftGroupDto {
    shift_group: String,
    period: String,
    total_passengers: usize,
    required_cars: usize,
    needs_extra_car: bool,
    slots: Vec<SlotDto>,
}

#[derive(Serialize)]
struct SlotDto {
    id: i32,
    departure_time: String,
    direction: String,
    bookings: Vec<BookingDto>,
    vehicles: Vec<VehicleDto>,
}

#[derive(Serialize, FromRow)]
struct BookingDto {
    id: i32,
    display_text: String,
    device_token: Uuid,
    has_yandex_sms: bool,
    booked_at: String,
    employee_id: Option<i32>,
}

#[derive(Serialize, FromRow)]
struct VehicleDto {
    id: i32,
    driver_type: String,
    title: String,
    details: String,
    status: String,
    parking_note: String,
}

#[derive(Deserialize)]
struct CreateBookingReq {
    slot_id: i32,
    display_text: String,
    device_token: Uuid,
    employee_id: Option<i32>,
    employee_pin: Option<String>,
}

#[derive(Deserialize)]
struct UpdateBookingReq {
    display_text: String,
    device_token: Uuid,
    employee_id: Option<i32>,
    employee_pin: Option<String>,
}

#[derive(Deserialize)]
struct DeleteBookingReq {
    device_token: Uuid,
    employee_id: Option<i32>,
    employee_pin: Option<String>,
}

#[derive(Deserialize)]
struct AssignVehicleReq {
    slot_id: i32,
    driver_id: Option<i32>, // ID водителя из staff_users, либо None для Яндекс Такси
    custom_details: Option<String>,
    employee_id: Option<i32>,
    employee_pin: Option<String>,
    device_token: Option<Uuid>,
}

#[derive(Deserialize)]
struct UpdateVehicleStatusReq {
    status: String,
    parking_note: Option<String>,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();

    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let master_pin = env::var("ADMIN_PIN").unwrap_or_else(|_| "4829".to_string());

    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&database_url)
        .await
        .expect("Failed to connect to PostgreSQL");

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("Failed to run migrations");

    ensure_upcoming_slots(&pool, 7).await;

    let bg_pool = pool.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            interval.tick().await;
            ensure_upcoming_slots(&bg_pool, 7).await;
        }
    });

    let (tx, _rx) = broadcast::channel::<String>(100);
    let state = Arc::new(AppState {
        db: pool,
        master_pin,
        tx,
    });

    let app = Router::new()
        .route("/api/health", get(|| async { "OK" }))
        .route(
            "/api/version",
            get(|| async {
                let raw = std::env::var("APP_VERSION").unwrap_or_else(|_| "dev".to_string());
                // Укорачиваем длинный git-хеш до 7 символов, если он передан в скобках
                let short = if let Some((prefix, hash)) = raw.split_once('(') {
                    let h = hash.trim_end_matches(')');
                    let short_h: String = h.chars().take(7).collect();
                    format!("{}({})", prefix, short_h)
                } else {
                    raw
                };
                Json(serde_json::json!({ "version": short }))
            }),
        )

        .route("/api/auth/verify-pin", post(verify_pin))
        .route("/api/schedule", get(get_schedule))
        .route("/api/bookings", post(create_booking))
        .route(
            "/api/admin/bookings/:id/yandex-sms",
            post(toggle_yandex_sms),
        )
        .route(
            "/api/admin/vehicles/:id/details",
            patch(update_vehicle_details),
        )
        .route(
            "/api/bookings/:id",
            patch(update_booking).delete(delete_booking),
        )
        .route("/api/admin/vehicles", post(assign_vehicle))
        .route(
            "/api/admin/vehicles/:id",
            patch(update_vehicle_status).delete(remove_vehicle),
        )
        .route("/api/employee/auth", post(employee_auth))
        .route(
            "/api/superadmin/employees",
            get(list_employees).post(admin_create_employee),
        )
        .route(
            "/api/superadmin/employees/:id",
            patch(admin_update_employee).delete(admin_delete_employee),
        )
        .route("/api/superadmin/staff", get(list_staff).post(create_staff))
        .route(
            "/api/superadmin/staff/:id",
            patch(update_staff).delete(delete_staff),
        )
        .route("/ws", get(ws_handler))
        .fallback_service(ServeDir::new("static"))
        .layer(CorsLayer::permissive())
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("0.0.0.0:8080").await.unwrap();
    tracing::info!("skataxi listening on 0.0.0.0:8080");
    axum::serve(listener, app).await.unwrap();
}

async fn resolve_auth(state: &AppState, headers: &HeaderMap) -> Result<AuthSession, StatusCode> {
    let pin = headers
        .get("X-Admin-Pin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();

    if pin.is_empty() {
        return Err(StatusCode::UNAUTHORIZED);
    }

    if pin == state.master_pin {
        return Ok(AuthSession {
            role: "superadmin".to_string(),
            staff_id: None,
            name: "Администратор".to_string(),
            car_info: String::new(),
        });
    }

    let row: Option<(i32, String, String, String, String)> = sqlx::query_as(
        "SELECT id, role, name, car_model, plate_number
         FROM staff_users WHERE pin_code = $1 AND is_active = TRUE",
    )
    .bind(pin)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    match row {
        Some((id, role, name, car_model, plate_number)) => {
            let car_info = if car_model.is_empty() && plate_number.is_empty() {
                String::new()
            } else {
                format!("{} {}", car_model, plate_number).trim().to_string()
            };
            Ok(AuthSession {
                role,
                staff_id: Some(id),
                name,
                car_info,
            })
        }
        None => Err(StatusCode::UNAUTHORIZED),
    }
}

async fn employee_auth(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<EmployeeAuthReq>,
) -> Result<Json<EmployeeAuthResp>, StatusCode> {
    let name = payload.full_name.trim();
    let pin = payload.pin_code.trim();
    if name.is_empty() || pin.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }

    // Ищем сотрудника по фамилии (без учёта регистра)
    let existing: Option<(i32, String, String)> = sqlx::query_as(
        "SELECT id, full_name, pin_code FROM employees WHERE LOWER(full_name) = LOWER($1)",
    )
    .bind(name)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    if let Some((id, db_name, db_pin)) = existing {
        if db_pin == pin {
            return Ok(Json(EmployeeAuthResp {
                id,
                full_name: db_name,
                pin_code: db_pin,
            }));
        } else {
            return Err(StatusCode::UNAUTHORIZED); // Фамилия занята, неверный PIN
        }
    }

    // Если нового сотрудника ещё нет в базе — регистрируем автоматически
    let row: (i32, String, String) = sqlx::query_as(
        "INSERT INTO employees (full_name, pin_code) VALUES ($1, $2) RETURNING id, full_name, pin_code",
    )
    .bind(name)
    .bind(pin)
    .fetch_one(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(EmployeeAuthResp {
        id: row.0,
        full_name: row.1,
        pin_code: row.2,
    }))
}

async fn can_employee_manage_yandex(
    db: &PgPool,
    slot_id: i32,
    emp_id: Option<i32>,
    emp_pin: Option<&str>,
    dev_token: Option<Uuid>,
) -> bool {
    let valid_emp = verify_employee_creds(db, emp_id, emp_pin).await;
    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT id FROM bookings
         WHERE slot_id = $1 AND has_yandex_sms = TRUE
           AND ((employee_id IS NOT NULL AND employee_id = $2) OR device_token = $3)
         LIMIT 1",
    )
    .bind(slot_id)
    .bind(valid_emp)
    .bind(dev_token)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();

    row.is_some()
}

async fn verify_employee_creds(
    db: &PgPool,
    emp_id: Option<i32>,
    emp_pin: Option<&str>,
) -> Option<i32> {
    let id = emp_id?;
    let pin = emp_pin?.trim();
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT id FROM employees WHERE id = $1 AND pin_code = $2")
            .bind(id)
            .bind(pin)
            .fetch_optional(db)
            .await
            .ok()?;
    row.map(|r| r.0)
}

async fn list_employees(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Vec<EmployeeDto>>, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if session.role != "superadmin" && session.role != "reception" {
        return Err(StatusCode::FORBIDDEN);
    }

    let rows: Vec<EmployeeDto> =
        sqlx::query_as("SELECT id, full_name, pin_code FROM employees ORDER BY full_name ASC")
            .fetch_all(&state.db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(rows))
}

async fn admin_create_employee(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<EmployeeAuthReq>,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if session.role != "superadmin" && session.role != "reception" {
        return Err(StatusCode::FORBIDDEN);
    }

    let name = payload.full_name.trim();
    let pin = payload.pin_code.trim();
    if name.is_empty() || pin.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }

    let res = sqlx::query("INSERT INTO employees (full_name, pin_code) VALUES ($1, $2)")
        .bind(name)
        .bind(pin)
        .execute(&state.db)
        .await;

    match res {
        Ok(_) => Ok(StatusCode::CREATED),
        Err(_) => Err(StatusCode::CONFLICT),
    }
}

async fn admin_update_employee(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
    Json(payload): Json<EmployeeAuthReq>,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if session.role != "superadmin" && session.role != "reception" {
        return Err(StatusCode::FORBIDDEN);
    }

    let name = payload.full_name.trim();
    let pin = payload.pin_code.trim();
    if name.is_empty() || pin.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }

    let res = sqlx::query("UPDATE employees SET full_name = $1, pin_code = $2 WHERE id = $3")
        .bind(name)
        .bind(pin)
        .bind(id)
        .execute(&state.db)
        .await;

    match res {
        Ok(r) if r.rows_affected() > 0 => Ok(StatusCode::OK),
        Ok(_) => Err(StatusCode::NOT_FOUND),
        Err(_) => Err(StatusCode::CONFLICT),
    }
}

async fn admin_delete_employee(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if session.role != "superadmin" && session.role != "reception" {
        return Err(StatusCode::FORBIDDEN);
    }

    sqlx::query("DELETE FROM employees WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(StatusCode::NO_CONTENT)
}

async fn verify_pin(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<AuthSession>, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    Ok(Json(session))
}

async fn list_staff(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Vec<StaffFullDto>>, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if session.role != "superadmin" {
        return Err(StatusCode::FORBIDDEN);
    }

    let rows: Vec<StaffFullDto> = sqlx::query_as(
        "SELECT id, role, name, car_model, plate_number, pin_code
         FROM staff_users WHERE is_active = TRUE ORDER BY role ASC, id ASC",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(rows))
}

async fn create_staff(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<CreateStaffReq>,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if session.role != "superadmin" {
        return Err(StatusCode::FORBIDDEN);
    }

    let name = payload.name.trim();
    let pin = payload.pin_code.trim();
    if name.is_empty() || pin.is_empty() || pin == state.master_pin {
        return Err(StatusCode::BAD_REQUEST);
    }

    let car_model = payload.car_model.unwrap_or_default().trim().to_string();
    let plate_number = payload.plate_number.unwrap_or_default().trim().to_string();

    let res = sqlx::query(
        "INSERT INTO staff_users (role, name, car_model, plate_number, pin_code)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(payload.role.trim())
    .bind(name)
    .bind(&car_model)
    .bind(&plate_number)
    .bind(pin)
    .execute(&state.db)
    .await;

    match res {
        Ok(_) => {
            let _ = state.tx.send("updated".to_string());
            Ok(StatusCode::CREATED)
        }
        Err(_) => Err(StatusCode::CONFLICT), // PIN уже занят
    }
}

async fn update_staff(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
    Json(payload): Json<CreateStaffReq>,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if session.role != "superadmin" {
        return Err(StatusCode::FORBIDDEN);
    }

    let name = payload.name.trim();
    let pin = payload.pin_code.trim();
    if name.is_empty() || pin.is_empty() || pin == state.master_pin {
        return Err(StatusCode::BAD_REQUEST);
    }

    let car_model = payload.car_model.unwrap_or_default().trim().to_string();
    let plate_number = payload.plate_number.unwrap_or_default().trim().to_string();

    let res = sqlx::query(
        "UPDATE staff_users
         SET role = $1, name = $2, car_model = $3, plate_number = $4, pin_code = $5
         WHERE id = $6",
    )
    .bind(payload.role.trim())
    .bind(name)
    .bind(&car_model)
    .bind(&plate_number)
    .bind(pin)
    .bind(id)
    .execute(&state.db)
    .await;

    match res {
        Ok(r) if r.rows_affected() > 0 => {
            let _ = state.tx.send("updated".to_string());
            Ok(StatusCode::OK)
        }
        Ok(_) => Err(StatusCode::NOT_FOUND),
        Err(_) => Err(StatusCode::CONFLICT),
    }
}

async fn delete_staff(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if session.role != "superadmin" {
        return Err(StatusCode::FORBIDDEN);
    }

    sqlx::query("DELETE FROM staff_users WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::NO_CONTENT)
}

async fn ensure_upcoming_slots(pool: &PgPool, days_ahead: i64) {
    let today = Local::now().date_naive();
    let templates = vec![
        ("morning_1", "morning", "09:10", "от Чёрной речки", 1),
        ("morning_1", "morning", "09:20", "от Беговой", 2),
        ("morning_2", "morning", "10:20", "от Чёрной речки", 3),
        ("morning_2", "morning", "10:30", "от Беговой", 4),
        ("evening_1830", "evening", "18:30", "до Беговой", 5),
        ("evening_1830", "evening", "18:30", "до Чёрной речки", 6),
        ("evening_2210", "evening", "22:10", "до Беговой", 7),
        ("evening_2210", "evening", "22:10", "до Чёрной речки", 8),
        ("evening_2300", "evening", "23:00", "до Беговой", 9),
        ("evening_2300", "evening", "23:00", "до Чёрной речки", 10),
    ];

    for offset in 0..days_ahead {
        let date = today + Duration::days(offset);
        for (group, period, time_str, dir, order) in &templates {
            let time = NaiveTime::parse_from_str(time_str, "%H:%M").unwrap();
            let _ = sqlx::query(
                "INSERT INTO slots (ride_date, shift_group, period, departure_time, direction, sort_order)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (ride_date, shift_group, direction) DO NOTHING",
            )
            .bind(date)
            .bind(group)
            .bind(period)
            .bind(time)
            .bind(dir)
            .bind(order)
            .execute(pool)
            .await;
        }
    }
}

#[derive(FromRow)]
struct SlotRow {
    id: i32,
    shift_group: String,
    period: String,
    departure_time: NaiveTime,
    direction: String,
}

async fn get_schedule(
    State(state): State<Arc<AppState>>,
    Query(q): Query<DateQuery>,
) -> Result<Json<ScheduleResponse>, StatusCode> {
    let target_date = q.date.unwrap_or_else(|| Local::now().date_naive());
    ensure_upcoming_slots(&state.db, 2).await;

    let drivers: Vec<PublicDriverDto> = sqlx::query_as(
        "SELECT id, name, car_model, plate_number
         FROM staff_users WHERE role = 'driver' AND is_active = TRUE ORDER BY id ASC",
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let slot_rows: Vec<SlotRow> = sqlx::query_as(
        "SELECT id, shift_group, period, departure_time, direction
         FROM slots WHERE ride_date = $1 ORDER BY sort_order ASC",
    )
    .bind(target_date)
    .fetch_all(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let mut groups: BTreeMap<String, (String, Vec<SlotDto>)> = BTreeMap::new();
    let mut group_order: Vec<String> = Vec::new();

    for row in slot_rows {
        let bookings: Vec<BookingDto> = sqlx::query_as(
            "SELECT id, display_text, device_token, employee_id, has_yandex_sms,
                    TO_CHAR(created_at AT TIME ZONE 'Europe/Moscow', 'HH24:MI') AS booked_at
             FROM bookings WHERE slot_id = $1 ORDER BY id ASC",
        )
        .bind(row.id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();

        let vehicles: Vec<VehicleDto> = sqlx::query_as(
            "SELECT id, driver_type, title, details, status, parking_note
             FROM assigned_vehicles WHERE slot_id = $1 ORDER BY id ASC",
        )
        .bind(row.id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();

        if !groups.contains_key(&row.shift_group) {
            group_order.push(row.shift_group.clone());
        }

        let entry = groups
            .entry(row.shift_group)
            .or_insert_with(|| (row.period, Vec::new()));

        entry.1.push(SlotDto {
            id: row.id,
            departure_time: row.departure_time.format("%H:%M").to_string(),
            direction: row.direction,
            bookings,
            vehicles,
        });
    }

    let mut shifts = Vec::new();
    for key in group_order {
        if let Some((period, slots)) = groups.remove(&key) {
            let total_passengers: usize = slots.iter().map(|s| s.bookings.len()).sum();
            let required_cars = if total_passengers == 0 {
                1
            } else {
                (total_passengers + 3) / 4
            };

            shifts.push(ShiftGroupDto {
                shift_group: key,
                period,
                total_passengers,
                required_cars,
                needs_extra_car: total_passengers > 4,
                slots,
            });
        }
    }

    Ok(Json(ScheduleResponse {
        date: target_date,
        shifts,
        drivers,
    }))
}

fn is_booking_closed(ride_date: NaiveDate, shift_group: &str) -> bool {
    let now = Local::now();
    let today = now.date_naive();
    let tomorrow = today + Duration::days(1);
    let current_time = now.time();

    let t_1700 = NaiveTime::from_hms_opt(17, 0, 0).unwrap();
    let t_2100 = NaiveTime::from_hms_opt(21, 0, 0).unwrap();

    if ride_date < today {
        return true;
    }

    if ride_date == today {
        if shift_group.starts_with("evening_") {
            return current_time >= t_1700;
        }
        if shift_group.starts_with("morning_") {
            return true;
        }
    }

    if ride_date == tomorrow && shift_group.starts_with("morning_") {
        return current_time >= t_2100;
    }

    false
}


async fn create_booking(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<CreateBookingReq>,
) -> Result<StatusCode, StatusCode> {
    let text = payload.display_text.trim();
    if text.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }

    let staff_session = resolve_auth(&state, &headers).await.ok();
    let is_reception_or_admin = matches!(
        staff_session.as_ref().map(|s| s.role.as_str()),
        Some("reception" | "superadmin")
    );

        // Получаем дату и группу смены слота
    let slot_info: Option<(NaiveDate, String)> =
        sqlx::query_as("SELECT ride_date, shift_group FROM slots WHERE id = $1")
            .bind(payload.slot_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let (ride_date, shift_group) = slot_info.ok_or(StatusCode::NOT_FOUND)?;

    if !is_reception_or_admin && is_booking_closed(ride_date, &shift_group) {
        return Err(StatusCode::LOCKED);
    }


    let valid_emp_id = verify_employee_creds(
        &state.db,
        payload.employee_id,
        payload.employee_pin.as_deref(),
    )
    .await;

    if !is_reception_or_admin {
        let existing: Option<(i32,)> = if let Some(emp_id) = valid_emp_id {
            sqlx::query_as(
                "SELECT b.id FROM bookings b
                 JOIN slots s_ex ON b.slot_id = s_ex.id
                 JOIN slots s_tg ON s_tg.id = $1
                 WHERE b.employee_id = $2 AND s_ex.ride_date = s_tg.ride_date AND s_ex.period = s_tg.period
                 LIMIT 1",
            )
            .bind(payload.slot_id)
            .bind(emp_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        } else {
            sqlx::query_as(
                "SELECT b.id FROM bookings b
                 JOIN slots s_ex ON b.slot_id = s_ex.id
                 JOIN slots s_tg ON s_tg.id = $1
                 WHERE b.device_token = $2 AND s_ex.ride_date = s_tg.ride_date AND s_ex.period = s_tg.period
                 LIMIT 1",
            )
            .bind(payload.slot_id)
            .bind(payload.device_token)
            .fetch_optional(&state.db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        };

        if existing.is_some() {
            return Err(StatusCode::CONFLICT);
        }
    }

    let token_to_save = if is_reception_or_admin && staff_session.is_some() {
        Uuid::new_v4()
    } else {
        payload.device_token
    };

    let emp_to_save = if is_reception_or_admin {
        None
    } else {
        valid_emp_id
    };

    sqlx::query(
        "INSERT INTO bookings (slot_id, display_text, device_token, employee_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(payload.slot_id)
    .bind(text)
    .bind(token_to_save)
    .bind(emp_to_save)
    .execute(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::CREATED)
}

async fn update_booking(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
    Json(payload): Json<UpdateBookingReq>,
) -> Result<StatusCode, StatusCode> {
    let text = payload.display_text.trim();
    if text.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }

    let is_staff = resolve_auth(&state, &headers).await.is_ok();

    if !is_staff {
        let slot_info: Option<(NaiveDate, String)> = sqlx::query_as(
            "SELECT s.ride_date, s.shift_group FROM bookings b JOIN slots s ON b.slot_id = s.id WHERE b.id = $1",
        )
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        if let Some((ride_date, shift_group)) = slot_info {
            if is_booking_closed(ride_date, &shift_group) {
                return Err(StatusCode::LOCKED);
            }
        }
    }

    let res = if is_staff {
        sqlx::query("UPDATE bookings SET display_text = $1 WHERE id = $2")
            .bind(text)
            .bind(id)
            .execute(&state.db)
            .await
    } else {
        let valid_emp_id = verify_employee_creds(
            &state.db,
            payload.employee_id,
            payload.employee_pin.as_deref(),
        )
        .await;

        sqlx::query(
            "UPDATE bookings SET display_text = $1
             WHERE id = $2 AND ((employee_id IS NOT NULL AND employee_id = $3) OR device_token = $4)",
        )
        .bind(text)
        .bind(id)
        .bind(valid_emp_id)
        .bind(payload.device_token)
        .execute(&state.db)
        .await
    };

    match res {
        Ok(r) if r.rows_affected() > 0 => {
            let _ = state.tx.send("updated".to_string());
            Ok(StatusCode::OK)
        }
        Ok(_) => Err(StatusCode::FORBIDDEN),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn delete_booking(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
    Json(payload): Json<DeleteBookingReq>,
) -> Result<StatusCode, StatusCode> {
    let is_staff = resolve_auth(&state, &headers).await.is_ok();

    if !is_staff {
        let slot_info: Option<(NaiveDate, String)> = sqlx::query_as(
            "SELECT s.ride_date, s.shift_group FROM bookings b JOIN slots s ON b.slot_id = s.id WHERE b.id = $1",
        )
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        if let Some((ride_date, shift_group)) = slot_info {
            if is_booking_closed(ride_date, &shift_group) {
                return Err(StatusCode::LOCKED);
            }
        }
    }

    let res = if is_staff {
        sqlx::query("DELETE FROM bookings WHERE id = $1")
            .bind(id)
            .execute(&state.db)
            .await
    } else {
        let valid_emp_id = verify_employee_creds(
            &state.db,
            payload.employee_id,
            payload.employee_pin.as_deref(),
        )
        .await;

        sqlx::query(
            "DELETE FROM bookings
             WHERE id = $1 AND ((employee_id IS NOT NULL AND employee_id = $2) OR device_token = $3)",
        )
        .bind(id)
        .bind(valid_emp_id)
        .bind(payload.device_token)
        .execute(&state.db)
        .await
    };

    match res {
        Ok(r) if r.rows_affected() > 0 => {
            let _ = state.tx.send("updated".to_string());
            Ok(StatusCode::NO_CONTENT)
        }
        Ok(_) => Err(StatusCode::FORBIDDEN),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn assign_vehicle(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AssignVehicleReq>,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;

    let staff = resolve_auth(&state, &headers).await.ok();

    if let Some(ref session) = staff {
        if session.role == "driver" && payload.driver_id != session.staff_id {
            return Err(StatusCode::FORBIDDEN);
        }
    } else {
        // Обычный сотрудник может добавить ТОЛЬКО Яндекс Такси (driver_id == None) и только при наличии метки Ya.Go СМС
        if payload.driver_id.is_some()
            || !can_employee_manage_yandex(
                &state.db,
                payload.slot_id,
                payload.employee_id,
                payload.employee_pin.as_deref(),
                payload.device_token,
            )
            .await
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
    }

    // Водитель может назначить только сам себя (не другого водителя и не такси)
    if session.role == "driver" && payload.driver_id != session.staff_id {
        return Err(StatusCode::FORBIDDEN);
    }

    let (driver_type, title, details) = if let Some(driver_id) = payload.driver_id {
        let row: Option<(String, String, String)> = sqlx::query_as(
            "SELECT name, car_model, plate_number FROM staff_users WHERE id = $1 AND role = 'driver'",
        )
        .bind(driver_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        let (name, car, plate) = row.ok_or(StatusCode::BAD_REQUEST)?;
        let title = format!("{} · {} {}", name, car, plate).trim().to_string();

        // Проверяем, не назначен ли уже этот водитель на данный слот
        let already_assigned: Option<(i32,)> =
            sqlx::query_as("SELECT id FROM assigned_vehicles WHERE slot_id = $1 AND title = $2")
                .bind(payload.slot_id)
                .bind(&title)
                .fetch_optional(&state.db)
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        if already_assigned.is_some() {
            return Ok(StatusCode::OK);
        }

        (
            "driver".to_string(),
            title,
            payload.custom_details.unwrap_or_default(),
        )
    } else {
        (
            "yandex".to_string(),
            "Яндекс Такси".to_string(),
            payload
                .custom_details
                .unwrap_or_else(|| "Машина заказана".to_string()),
        )
    };

    sqlx::query(
        "INSERT INTO assigned_vehicles (slot_id, driver_type, title, details)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(payload.slot_id)
    .bind(&driver_type)
    .bind(&title)
    .bind(&details)
    .execute(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::CREATED)
}

async fn update_vehicle_status(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
    Json(payload): Json<UpdateVehicleStatusReq>,
) -> Result<StatusCode, StatusCode> {
    let _session = resolve_auth(&state, &headers).await?;

    sqlx::query(
        "UPDATE assigned_vehicles
         SET status = $1, parking_note = COALESCE($2, parking_note), updated_at = NOW()
         WHERE id = $3",
    )
    .bind(&payload.status)
    .bind(&payload.parking_note)
    .bind(id)
    .execute(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let _ = state.tx.send(format!("vehicle_status:{}", payload.status));
    Ok(StatusCode::OK)
}

async fn remove_vehicle(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;

    let res = if session.role == "driver" {
        sqlx::query("DELETE FROM assigned_vehicles WHERE id = $1 AND title LIKE $2")
            .bind(id)
            .bind(format!("{} ·%", session.name))
            .execute(&state.db)
            .await
    } else {
        sqlx::query("DELETE FROM assigned_vehicles WHERE id = $1")
            .bind(id)
            .execute(&state.db)
            .await
    };

    match res {
        Ok(r) if r.rows_affected() > 0 => {
            let _ = state.tx.send("updated".to_string());
            Ok(StatusCode::NO_CONTENT)
        }
        Ok(_) => Err(StatusCode::FORBIDDEN),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn toggle_yandex_sms(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let _session = resolve_auth(&state, &headers).await?;

    sqlx::query("UPDATE bookings SET has_yandex_sms = NOT has_yandex_sms WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
struct UpdateVehicleDetailsReq {
    details: String,
    employee_id: Option<i32>,
    employee_pin: Option<String>,
    device_token: Option<Uuid>,
}

async fn update_vehicle_details(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
    Json(payload): Json<UpdateVehicleDetailsReq>,
) -> Result<StatusCode, StatusCode> {
    if resolve_auth(&state, &headers).await.is_err() {
        let slot_row: Option<(i32,)> =
            sqlx::query_as("SELECT slot_id FROM assigned_vehicles WHERE id = $1 AND driver_type = 'yandex'")
                .bind(id)
                .fetch_optional(&state.db)
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        let (slot_id,) = slot_row.ok_or(StatusCode::FORBIDDEN)?;
        if !can_employee_manage_yandex(
            &state.db,
            slot_id,
            payload.employee_id,
            payload.employee_pin.as_deref(),
            payload.device_token,
        )
        .await
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
    }

    sqlx::query("UPDATE assigned_vehicles SET details = $1, updated_at = NOW() WHERE id = $2")
        .bind(payload.details.trim())
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::OK)
}


async fn ws_handler(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> impl IntoResponse {
    ws.on_upgrade(|socket| handle_socket(socket, state))
}
async fn handle_socket(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.tx.subscribe();
    while let Ok(msg) = rx.recv().await {
        if socket.send(Message::Text(msg)).await.is_err() {
            break;
        }
    }
}
