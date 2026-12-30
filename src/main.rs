use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, patch, post},
    Json, Router,
};
use chrono::{
    DateTime, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc,
};
use serde::{Deserialize, Serialize};
use sqlx::{postgres::PgPoolOptions, FromRow, PgPool};
use std::{collections::BTreeMap, env, sync::Arc};
use tokio::sync::broadcast;
use tower_http::{cors::CorsLayer, services::ServeDir};
use uuid::Uuid;
mod fcm;

struct AppState {
    db: PgPool,
    master_pin: String,
    tx: broadcast::Sender<String>,
    fcm: Arc<fcm::FcmSender>,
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
    yago_requests: Vec<YagoRequestDto>,
}

#[derive(Serialize, FromRow)]
struct YagoRequestDto {
    id: i32,
    ride_date: NaiveDate,
    shift_group: String,
    requested_by: String,
    cars_needed: i32,
    note: Option<String>,
    created_at_fmt: String,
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
    updated_at_fmt: String,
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
    no_penalty: Option<bool>,
}

#[derive(Deserialize)]
struct AssignVehicleReq {
    slot_id: i32,
    driver_id: Option<i32>,
    custom_details: Option<String>,
    employee_id: Option<i32>,
    employee_pin: Option<String>,
    device_token: Option<Uuid>,
}

#[derive(Deserialize)]
struct UpdateVehicleStatusReq {
    status: String,
    parking_note: Option<String>,
    employee_id: Option<i32>,
    employee_pin: Option<String>,
    device_token: Option<Uuid>,
}

#[derive(Deserialize)]
struct CreateYagoReq {
    ride_date: NaiveDate,
    shift_group: String,
    cars_needed: Option<i32>,
    note: Option<String>,
}

#[derive(Deserialize)]
struct NoShowReq {
    booking_id: i32,
    note: Option<String>,
}

#[derive(Deserialize)]
struct LogFilterQuery {
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    event_type: Option<String>,
    driver_name: Option<String>,
}

#[derive(Serialize, FromRow)]
struct TripLogDto {
    id: i32,
    event_type: String,
    ride_date: NaiveDate,
    shift_group: String,
    slot_time: String,
    direction: String,
    driver_name: Option<String>,
    vehicle_info: Option<String>,
    employee_name: Option<String>,
    passengers_count: i32,
    passengers_list: Option<String>,
    minutes_before_departure: Option<i32>,
    is_penalty: bool,
    recorded_by: String,
    notes: Option<String>,
    created_at: DateTime<Utc>,
    departed_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct LogsResponse {
    logs: Vec<TripLogDto>,
    driver_stats: BTreeMap<String, (usize, i64)>, // driver -> (trips, total_passengers)
    yago_count: usize,
    penalty_count: usize,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();

    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let master_pin = env::var("ADMIN_PIN").unwrap_or_else(|_| "change_me".to_string());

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
        fcm: fcm::FcmSender::from_env(),
    });

    let auto_pool = state.db.clone();
    let auto_tx = state.tx.clone();
    let auto_fcm = state.fcm.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            interval.tick().await;
            auto_depart_yandex(&auto_pool, &auto_tx, &auto_fcm).await;
        }
    });

    let app = Router::new()
        .route("/api/health", get(|| async { "OK" }))
        .route(
            "/api/version",
            get(|| async {
                let raw = std::env::var("APP_VERSION").unwrap_or_else(|_| "dev".to_string());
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
        .route("/api/fcm/register", post(register_fcm_token))
        .route("/api/auth/verify-pin", post(verify_pin))
        .route("/api/schedule", get(get_schedule))
        .route("/api/bookings", post(create_booking))
        .route(
            "/api/admin/bookings/:id/yandex-sms",
            post(toggle_yandex_sms),
        )
        .route(
            "/api/driver/yago-request/:id",
            axum::routing::delete(delete_yago_request),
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
        .route("/api/driver/yago-request", post(create_yago_request))
        .route(
            "/api/driver/yago-request/:id/resolve",
            post(resolve_yago_request),
        )
        .route("/api/driver/no-show", post(report_no_show))
        .route("/api/admin/logs", get(list_logs))
        .route("/api/admin/logs/export.csv", get(export_logs_csv))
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
        .route("/api/admin/slots", post(create_custom_slot))
        .route(
            "/api/admin/slots/:id",
            axum::routing::delete(delete_custom_slot),
        )
        .route("/api/push/subscribe", post(push_subscribe))
        .route(
            "/api/push/public-key",
            get(|| async {
                Json(serde_json::json!({
                    "publicKey": env::var("VAPID_PUBLIC_KEY").unwrap_or_default()
                }))
            }),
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

    resolve_auth_by_pin(state, pin).await
}

async fn resolve_auth_by_pin(state: &AppState, pin: &str) -> Result<AuthSession, StatusCode> {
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

fn minutes_until_departure(ride_date: NaiveDate, dep_time: NaiveTime) -> i32 {
    let naive_dt = NaiveDateTime::new(ride_date, dep_time);
    let dep_local = Local
        .from_local_datetime(&naive_dt)
        .single()
        .unwrap_or_else(|| Local::now());
    let diff = dep_local.signed_duration_since(Local::now());
    diff.num_minutes() as i32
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
            return Err(StatusCode::UNAUTHORIZED);
        }
    }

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
        Err(_) => Err(StatusCode::CONFLICT),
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

    let yago_requests: Vec<YagoRequestDto> = sqlx::query_as(
        "SELECT id, ride_date, shift_group, requested_by, cars_needed, note,
                TO_CHAR(created_at AT TIME ZONE 'Europe/Moscow', 'HH24:MI') AS created_at_fmt
         FROM yago_requests
         WHERE ride_date = $1 AND resolved = FALSE
         ORDER BY id DESC",
    )
    .bind(target_date)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let slot_rows: Vec<SlotRow> = sqlx::query_as(
        "SELECT id, shift_group, period, departure_time, direction
         FROM slots WHERE ride_date = $1 ORDER BY departure_time ASC, sort_order ASC",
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
                    TO_CHAR(created_at AT TIME ZONE 'Europe/Moscow', 'DD.MM HH24:MI') AS booked_at
             FROM bookings WHERE slot_id = $1 ORDER BY id ASC",
        )
        .bind(row.id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();

        let vehicles: Vec<VehicleDto> = sqlx::query_as(
            "SELECT id, driver_type, title, details, status, parking_note,
                    TO_CHAR(updated_at AT TIME ZONE 'Europe/Moscow', 'HH24:MI') AS updated_at_fmt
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
        yago_requests,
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

    if shift_group.starts_with("custom_") {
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
    if matches!(
        staff_session.as_ref().map(|s| s.role.as_str()),
        Some("auditor")
    ) {
        return Err(StatusCode::FORBIDDEN);
    }
    let is_reception_or_admin = matches!(
        staff_session.as_ref().map(|s| s.role.as_str()),
        Some("reception" | "superadmin")
    );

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

    let final_display_text = if is_reception_or_admin && !text.ends_with("[R]") {
        format!("{} [R]", text)
    } else {
        text.to_string()
    };

    sqlx::query(
        "INSERT INTO bookings (slot_id, display_text, device_token, employee_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(payload.slot_id)
    .bind(&final_display_text)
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

    let staff_session = resolve_auth(&state, &headers).await.ok();
    if matches!(
        staff_session.as_ref().map(|s| s.role.as_str()),
        Some("auditor")
    ) {
        return Err(StatusCode::FORBIDDEN);
    }

    let is_staff = staff_session.is_some();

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
    let staff_session = resolve_auth(&state, &headers).await.ok();
    if matches!(
        staff_session.as_ref().map(|s| s.role.as_str()),
        Some("auditor")
    ) {
        return Err(StatusCode::FORBIDDEN);
    }
    let is_staff = staff_session.is_some();

    let booking_info: Option<(String, NaiveDate, String, NaiveTime, String)> = sqlx::query_as(
        "SELECT b.display_text, s.ride_date, s.shift_group, s.departure_time, s.direction
         FROM bookings b JOIN slots s ON b.slot_id = s.id WHERE b.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let (emp_name, ride_date, shift_group, dep_time, direction) =
        booking_info.ok_or(StatusCode::NOT_FOUND)?;

    if !is_staff && is_booking_closed(ride_date, &shift_group) {
        return Err(StatusCode::LOCKED);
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
            if let Some(session) = staff_session {
                let mins_left = minutes_until_departure(ride_date, dep_time);
                if mins_left < 60 && mins_left >= -30 {
                    let is_penalty = !payload.no_penalty.unwrap_or(false);
                    let _ = sqlx::query(
                        "INSERT INTO trip_logs (
                            event_type, ride_date, shift_group, slot_time, direction,
                            employee_name, minutes_before_departure, is_penalty, recorded_by, notes
                         ) VALUES ('late_cancel', $1, $2, $3, $4, $5, $6, $7, $8, $9)",
                    )
                    .bind(ride_date)
                    .bind(&shift_group)
                    .bind(dep_time.format("%H:%M").to_string())
                    .bind(&direction)
                    .bind(&emp_name)
                    .bind(mins_left)
                    .bind(is_penalty)
                    .bind(&session.name)
                    .bind(if is_penalty {
                        "Отмена менее чем за 1 час до выезда"
                    } else {
                        "Отмена < 1 ч (уважительная причина)"
                    })
                    .execute(&state.db)
                    .await;
                }
            }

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
    let staff = resolve_auth(&state, &headers).await.ok();
    let mut recorded_by = "Сотрудник (Ya.Go СМС)".to_string();

    if let Some(ref session) = staff {
        if session.role == "auditor" {
            return Err(StatusCode::FORBIDDEN);
        }
        if session.role == "driver" && payload.driver_id != session.staff_id {
            return Err(StatusCode::FORBIDDEN);
        }
        recorded_by = session.name.clone();
    } else if payload.driver_id.is_some()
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

    let (driver_type, title, details, driver_name_opt) = if let Some(driver_id) = payload.driver_id
    {
        let row: Option<(String, String, String)> = sqlx::query_as(
            "SELECT name, car_model, plate_number FROM staff_users WHERE id = $1 AND role = 'driver'",
        )
        .bind(driver_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        let (name, car, plate) = row.ok_or(StatusCode::BAD_REQUEST)?;
        let title = format!("{} · {} {}", name, car, plate).trim().to_string();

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
            Some(name),
        )
    } else {
        (
            "yandex".to_string(),
            "Яндекс Такси".to_string(),
            payload
                .custom_details
                .unwrap_or_else(|| "Машина заказана".to_string()),
            Some("Яндекс Такси".to_string()),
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

    if let Ok(Some((ride_date, shift_group, dep_time, direction))) =
        sqlx::query_as::<_, (NaiveDate, String, NaiveTime, String)>(
            "SELECT ride_date, shift_group, departure_time, direction FROM slots WHERE id = $1",
        )
        .bind(payload.slot_id)
        .fetch_optional(&state.db)
        .await
    {
        let passengers: Vec<(String,)> =
            sqlx::query_as("SELECT display_text FROM bookings WHERE slot_id = $1 ORDER BY id ASC")
                .bind(payload.slot_id)
                .fetch_all(&state.db)
                .await
                .unwrap_or_default();

        let p_count = passengers.len() as i32;
        let p_list = passengers
            .into_iter()
            .map(|p| p.0)
            .collect::<Vec<_>>()
            .join(", ");

        let ev_type = if driver_type == "driver" {
            "driver_trip"
        } else {
            "yago_taxi"
        };

        let _ = sqlx::query(
            "INSERT INTO trip_logs (
                event_type, ride_date, shift_group, slot_time, direction,
                driver_name, vehicle_info, passengers_count, passengers_list, recorded_by
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(ev_type)
        .bind(ride_date)
        .bind(&shift_group)
        .bind(dep_time.format("%H:%M").to_string())
        .bind(&direction)
        .bind(&driver_name_opt)
        .bind(format!("{} {}", title, details).trim().to_string())
        .bind(p_count)
        .bind(&p_list)
        .bind(&recorded_by)
        .execute(&state.db)
        .await;
    }

    let fcm_clone = state.fcm.clone();
    let db_clone = state.db.clone();
    let slot_id_copy = payload.slot_id;
    let push_body = format!("{} {}", title, details).trim().to_string();
    tokio::spawn(async move {
        fcm_clone
            .notify_slot_passengers(&db_clone, slot_id_copy, "🚗 Назначена машина", &push_body)
            .await;
    });

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::CREATED)
}

async fn update_vehicle_status(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
    Json(payload): Json<UpdateVehicleStatusReq>,
) -> Result<StatusCode, StatusCode> {
    if !matches!(payload.status.as_str(), "assigned" | "arrived" | "departed") {
        return Err(StatusCode::BAD_REQUEST);
    }

    let staff = resolve_auth(&state, &headers).await.ok();
    if matches!(staff.as_ref().map(|s| s.role.as_str()), Some("auditor")) {
        return Err(StatusCode::FORBIDDEN);
    }

    if staff.is_none() {
        // Не staff — можно менять статус только у Яндекс-машины, если это его Ya.Go бронь
        let slot_row: Option<(i32,)> = sqlx::query_as(
            "SELECT slot_id FROM assigned_vehicles WHERE id = $1 AND driver_type = 'yandex'",
        )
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

    let res = if let Some(ref session) = staff {
        if session.role == "driver" {
            sqlx::query(
                "UPDATE assigned_vehicles
                 SET status = $1, parking_note = COALESCE($2, parking_note), updated_at = NOW()
                 WHERE id = $3 AND title LIKE $4",
            )
            .bind(&payload.status)
            .bind(&payload.parking_note)
            .bind(id)
            .bind(format!("{} ·%", session.name))
            .execute(&state.db)
            .await
        } else {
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
        }
    } else {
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
    }
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    if res.rows_affected() == 0 {
        return Err(StatusCode::FORBIDDEN);
    }

    if payload.status == "departed" {
        if let Ok(Some((ride_date, shift_group, dep_time, direction, driver_type, title))) =
            sqlx::query_as::<_, (NaiveDate, String, NaiveTime, String, String, String)>(
                "SELECT s.ride_date, s.shift_group, s.departure_time, s.direction, v.driver_type, v.title
                 FROM assigned_vehicles v
                 JOIN slots s ON v.slot_id = s.id
                 WHERE v.id = $1",
            )
            .bind(id)
            .fetch_optional(&state.db)
            .await
        {
            if driver_type == "driver" && shift_group.starts_with("evening_") {
                let _ = sqlx::query(
                    "UPDATE assigned_vehicles
                     SET status = 'departed', updated_at = NOW()
                     WHERE id <> $1 AND driver_type = 'driver' AND title = $2
                       AND slot_id IN (SELECT id FROM slots WHERE ride_date = $3 AND shift_group = $4)",
                )
                .bind(id)
                .bind(&title)
                .bind(ride_date)
                .bind(&shift_group)
                .execute(&state.db)
                .await;
            }

            if driver_type == "driver" {
                let _ = sqlx::query(
                    "UPDATE trip_logs SET departed_at = NOW()
                     WHERE ride_date = $1 AND shift_group = $2 AND event_type = 'driver_trip'
                       AND slot_time = $3
                       AND vehicle_info LIKE $4 AND departed_at IS NULL",
                )
                .bind(ride_date)
                .bind(&shift_group)
                .bind(dep_time.format("%H:%M").to_string())
                .bind(format!("{}%", title))
                .execute(&state.db)
                .await;
            } else {
                let _ = sqlx::query(
                    "UPDATE trip_logs SET departed_at = NOW()
                     WHERE ride_date = $1 AND shift_group = $2 AND slot_time = $3 AND direction = $4
                       AND event_type = 'yago_taxi' AND departed_at IS NULL",
                )
                .bind(ride_date)
                .bind(&shift_group)
                .bind(dep_time.format("%H:%M").to_string())
                .bind(&direction)
                .execute(&state.db)
                .await;
            }
        }
    }

    if payload.status == "arrived" || payload.status == "departed" {
        if let Ok(Some((slot_id, title, park_note))) = sqlx::query_as::<_, (i32, String, String)>(
            "SELECT slot_id, title, parking_note FROM assigned_vehicles WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&state.db)
        .await
        {
            let fcm_clone = state.fcm.clone();
            let db_clone = state.db.clone();
            let (push_title, push_body) = if payload.status == "arrived" {
                let place = if park_note.is_empty() {
                    "На посадке".to_string()
                } else {
                    park_note
                };
                ("📍 Водитель на месте!", format!("{} · {}", title, place))
            } else {
                ("🏁 Машина отправилась", title)
            };
            tokio::spawn(async move {
                fcm_clone
                    .notify_slot_passengers(&db_clone, slot_id, push_title, &push_body)
                    .await;
            });
        }
    }

    let _ = state.tx.send(format!("vehicle_status:{}", payload.status));
    Ok(StatusCode::OK)
}

async fn remove_vehicle(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;

    if session.role == "auditor" {
        return Err(StatusCode::FORBIDDEN);
    }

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

    if _session.role == "auditor" {
        return Err(StatusCode::FORBIDDEN);
    }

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
    match resolve_auth(&state, &headers).await {
        Ok(session) if session.role == "auditor" => return Err(StatusCode::FORBIDDEN),
        Ok(_) => {}
        Err(_) => {
            let slot_row: Option<(i32,)> = sqlx::query_as(
                "SELECT slot_id FROM assigned_vehicles WHERE id = $1 AND driver_type = 'yandex'",
            )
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

async fn create_yago_request(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<CreateYagoReq>,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;

    if session.role == "auditor" {
        return Err(StatusCode::FORBIDDEN);
    }

    let cars = payload.cars_needed.unwrap_or(1).max(1);
    let note = payload.note.unwrap_or_default().trim().to_string();

    sqlx::query(
        "INSERT INTO yago_requests (ride_date, shift_group, requested_by, cars_needed, note)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(payload.ride_date)
    .bind(payload.shift_group.trim())
    .bind(&session.name)
    .bind(cars)
    .bind(&note)
    .execute(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let _ = sqlx::query(
        "INSERT INTO trip_logs (
            event_type, ride_date, shift_group, slot_time, direction,
            driver_name, recorded_by, notes
         ) VALUES ('yago_request', $1, $2, '-', 'Весь рейс', $3, $3, $4)",
    )
    .bind(payload.ride_date)
    .bind(payload.shift_group.trim())
    .bind(&session.name)
    .bind(
        format!("Запрошено машин Ya.Go: {}. {}", cars, note)
            .trim()
            .to_string(),
    )
    .execute(&state.db)
    .await;

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::CREATED)
}

async fn resolve_yago_request(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let _session = resolve_auth(&state, &headers).await?;
    if _session.role == "auditor" {
        return Err(StatusCode::FORBIDDEN);
    }

    sqlx::query("UPDATE yago_requests SET resolved = TRUE WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::OK)
}

async fn delete_yago_request(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;

    let row: Option<(String,)> =
        sqlx::query_as("SELECT requested_by FROM yago_requests WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let (requested_by,) = row.ok_or(StatusCode::NOT_FOUND)?;

    let allowed = session.role == "superadmin"
        || (session.role == "driver" && requested_by == session.name);

    if !allowed {
        return Err(StatusCode::FORBIDDEN);
    }

    sqlx::query("DELETE FROM yago_requests WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::NO_CONTENT)
}

async fn report_no_show(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<NoShowReq>,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;

    if session.role == "auditor" {
        return Err(StatusCode::FORBIDDEN);
    }

    let info: Option<(String, NaiveDate, String, NaiveTime, String)> = sqlx::query_as(
        "SELECT b.display_text, s.ride_date, s.shift_group, s.departure_time, s.direction
         FROM bookings b JOIN slots s ON b.slot_id = s.id WHERE b.id = $1",
    )
    .bind(payload.booking_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let (emp_name, ride_date, shift_group, dep_time, direction) =
        info.ok_or(StatusCode::NOT_FOUND)?;

    let note = payload
        .note
        .unwrap_or_else(|| "Не явился на посадку (ожидание 3 мин.)".to_string());

    sqlx::query(
        "INSERT INTO trip_logs (
            event_type, ride_date, shift_group, slot_time, direction,
            driver_name, employee_name, is_penalty, recorded_by, notes
         ) VALUES ('no_show', $1, $2, $3, $4, $5, $6, TRUE, $7, $8)",
    )
    .bind(ride_date)
    .bind(&shift_group)
    .bind(dep_time.format("%H:%M").to_string())
    .bind(&direction)
    .bind(&session.name)
    .bind(&emp_name)
    .bind(&session.name)
    .bind(note.trim())
    .execute(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::CREATED)
}

async fn fetch_filtered_logs(
    db: &PgPool,
    q: &LogFilterQuery,
) -> Result<Vec<TripLogDto>, StatusCode> {
    let from = q
        .date_from
        .unwrap_or_else(|| Local::now().date_naive() - Duration::days(30));
    let to = q
        .date_to
        .unwrap_or_else(|| Local::now().date_naive() + Duration::days(7));

    sqlx::query_as::<_, TripLogDto>(
        "SELECT * FROM trip_logs
         WHERE ride_date BETWEEN $1 AND $2
           AND ($3::text IS NULL OR $3 = '' OR event_type = $3)
           AND ($4::text IS NULL OR $4 = '' OR driver_name ILIKE '%' || $4 || '%' OR employee_name ILIKE '%' || $4 || '%')
         ORDER BY ride_date DESC, slot_time DESC, id DESC
         LIMIT 1000",
    )
    .bind(from)
    .bind(to)
    .bind(&q.event_type)
    .bind(&q.driver_name)
    .fetch_all(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn list_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<LogFilterQuery>,
) -> Result<Json<LogsResponse>, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if !matches!(
        session.role.as_str(),
        "superadmin" | "reception" | "auditor"
    ) {
        return Err(StatusCode::FORBIDDEN);
    }

    let logs = fetch_filtered_logs(&state.db, &q).await?;

    let mut driver_stats: BTreeMap<String, (usize, i64)> = BTreeMap::new();
    let mut yago_count = 0usize;
    let mut penalty_count = 0usize;

    for item in &logs {
        if item.event_type == "driver_trip" {
            if let Some(ref d_name) = item.driver_name {
                let entry = driver_stats.entry(d_name.clone()).or_insert((0, 0));
                entry.0 += 1;
                entry.1 += item.passengers_count as i64;
            }
        } else if item.event_type == "yago_taxi" {
            yago_count += 1;
        }
        if item.is_penalty {
            penalty_count += 1;
        }
    }

    Ok(Json(LogsResponse {
        logs,
        driver_stats,
        yago_count,
        penalty_count,
    }))
}

async fn export_logs_csv(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<LogFilterQuery>,
) -> Result<impl IntoResponse, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if !matches!(
        session.role.as_str(),
        "superadmin" | "reception" | "auditor"
    ) {
        return Err(StatusCode::FORBIDDEN);
    }

    let rows = fetch_filtered_logs(&state.db, &q)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    let _ = ws.set_name("Журнал SKA Taxi");
    ws.set_freeze_panes(1, 0).ok();

    let header_fmt = rust_xlsxwriter::Format::new()
        .set_bold()
        .set_font_color(rust_xlsxwriter::Color::White)
        .set_background_color(rust_xlsxwriter::Color::RGB(0x0F172A))
        .set_align(rust_xlsxwriter::FormatAlign::Center)
        .set_align(rust_xlsxwriter::FormatAlign::VerticalCenter)
        .set_border(rust_xlsxwriter::FormatBorder::Thin);

    let cell_fmt = rust_xlsxwriter::Format::new()
        .set_border(rust_xlsxwriter::FormatBorder::Thin)
        .set_border_color(rust_xlsxwriter::Color::RGB(0xCBD5E1))
        .set_align(rust_xlsxwriter::FormatAlign::VerticalCenter);

    let center_fmt = cell_fmt
        .clone()
        .set_align(rust_xlsxwriter::FormatAlign::Center);

    let penalty_fmt = center_fmt
        .clone()
        .set_bold()
        .set_font_color(rust_xlsxwriter::Color::RGB(0xB91C1C))
        .set_background_color(rust_xlsxwriter::Color::RGB(0xFEE2E2));

    let yago_fmt = cell_fmt
        .clone()
        .set_background_color(rust_xlsxwriter::Color::RGB(0xFEF3C7));

    let total_fmt = rust_xlsxwriter::Format::new()
        .set_bold()
        .set_background_color(rust_xlsxwriter::Color::RGB(0xE2E8F0))
        .set_border(rust_xlsxwriter::FormatBorder::Thin);

    let titles = [
        "ID",
        "Дата рейса",
        "Время",
        "Направление",
        "Событие",
        "Водитель",
        "Автомобиль",
        "Сотрудник",
        "Пассажиров",
        "Список пассажиров",
        "Мин. до выезда",
        "Штраф",
        "Кто зафиксировал",
        "Примечание",
        "Дата и время записи",
        "Уехал",
    ];

    let _ = ws.set_row_height(0, 26);
    for (col, title) in titles.iter().enumerate() {
        let _ = ws.write_string_with_format(0, col as u16, *title, &header_fmt);
    }

    let mut total_passengers: i64 = 0;

    for (idx, r) in rows.iter().enumerate() {
        let row_num = (idx + 1) as u32;
        let _ = ws.set_row_height(row_num, 20);

        let ev_label = match r.event_type.as_str() {
            "driver_trip" => "Рейс штатного водителя",
            "yago_taxi" => "Вызов Яндекс Такси",
            "yago_request" => "Запрос 2-й машины Ya.Go",
            "late_cancel" => "Поздняя отмена (<1 ч)",
            "no_show" => "Неявка на посадку",
            other => other,
        };

        let row_style = if r.is_penalty {
            &penalty_fmt
        } else if r.event_type == "yago_taxi" {
            &yago_fmt
        } else {
            &cell_fmt
        };

        let center_style = if r.is_penalty {
            &penalty_fmt
        } else {
            &center_fmt
        };

        total_passengers += r.passengers_count as i64;

        let _ = ws.write_number_with_format(row_num, 0, r.id as f64, center_style);
        let _ = ws.write_string_with_format(
            row_num,
            1,
            r.ride_date.format("%d.%m.%Y").to_string(),
            center_style,
        );
        let _ = ws.write_string_with_format(row_num, 2, &r.slot_time, center_style);
        let _ = ws.write_string_with_format(row_num, 3, &r.direction, row_style);
        let _ = ws.write_string_with_format(row_num, 4, ev_label, row_style);
        let _ = ws.write_string_with_format(
            row_num,
            5,
            r.driver_name.as_deref().unwrap_or(""),
            row_style,
        );
        let _ = ws.write_string_with_format(
            row_num,
            6,
            r.vehicle_info.as_deref().unwrap_or(""),
            row_style,
        );
        let _ = ws.write_string_with_format(
            row_num,
            7,
            r.employee_name.as_deref().unwrap_or(""),
            row_style,
        );
        let _ = ws.write_number_with_format(row_num, 8, r.passengers_count as f64, center_style);
        let _ = ws.write_string_with_format(
            row_num,
            9,
            r.passengers_list.as_deref().unwrap_or(""),
            row_style,
        );

        if let Some(m) = r.minutes_before_departure {
            let _ = ws.write_number_with_format(row_num, 10, m as f64, center_style);
        } else {
            let _ = ws.write_string_with_format(row_num, 10, "", center_style);
        }

        let _ = ws.write_string_with_format(
            row_num,
            11,
            if r.is_penalty { "ДА" } else { "Нет" },
            if r.is_penalty {
                &penalty_fmt
            } else {
                &center_fmt
            },
        );
        let _ = ws.write_string_with_format(row_num, 12, &r.recorded_by, center_style);
        let _ =
            ws.write_string_with_format(row_num, 13, r.notes.as_deref().unwrap_or(""), row_style);
        let created_msk = (r.created_at + Duration::hours(3))
            .format("%d.%m.%Y %H:%M")
            .to_string();
        let _ = ws.write_string_with_format(row_num, 14, created_msk, center_style);

        let departed_msk = r
            .departed_at
            .map(|dt| {
                (dt + Duration::hours(3))
                    .format("%d.%m.%Y %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let _ = ws.write_string_with_format(row_num, 15, departed_msk, center_style);
    }

    // Итоговая строка внизу таблицы
    let last_row = (rows.len() + 1) as u32;
    let _ = ws.set_row_height(last_row, 22);
    for col in 0..titles.len() as u16 {
        let _ = ws.write_string_with_format(last_row, col, "", &total_fmt);
    }
    let _ = ws.write_string_with_format(last_row, 1, "ИТОГО:", &total_fmt);
    let _ = ws.write_number_with_format(
        last_row,
        8,
        total_passengers as f64,
        &total_fmt
            .clone()
            .set_align(rust_xlsxwriter::FormatAlign::Center),
    );

    // Автоширина колонок и автофильтр
    ws.autofit();
    let _ = ws.autofilter(0, 0, rows.len() as u32, (titles.len() - 1) as u16);

    let buf = wb
        .save_to_buffer()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok((
        [
            (
                header::CONTENT_TYPE,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"skataxi_logs.xlsx\"",
            ),
        ],
        buf,
    ))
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

#[derive(Deserialize)]
struct RegisterFcmReq {
    fcm_token: String,
    device_token: Uuid,
    employee_id: Option<i32>,
}

async fn register_fcm_token(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<RegisterFcmReq>,
) -> Result<StatusCode, StatusCode> {
    let tok = payload.fcm_token.trim();
    if tok.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    sqlx::query(
        "INSERT INTO fcm_tokens (fcm_token, device_token, employee_id, updated_at)
         VALUES ($1, $2, $3, NOW())
         ON CONFLICT (fcm_token) DO UPDATE
         SET device_token = EXCLUDED.device_token,
             employee_id = COALESCE(EXCLUDED.employee_id, fcm_tokens.employee_id),
             updated_at = NOW()",
    )
    .bind(tok)
    .bind(payload.device_token)
    .bind(payload.employee_id)
    .execute(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
struct CreateCustomSlotReq {
    ride_date: NaiveDate,
    departure_time: String, // "08:30"
    direction: String,      // "из Лисьего носа" или "от Работы до Беговой"
    passenger_name: Option<String>,
    device_token: Option<Uuid>,
}

async fn create_custom_slot(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<CreateCustomSlotReq>,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if session.role != "superadmin" && session.role != "reception" {
        return Err(StatusCode::FORBIDDEN);
    }

    let dir = payload.direction.trim();
    if dir.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }

    let dep_time = NaiveTime::parse_from_str(payload.departure_time.trim(), "%H:%M")
        .map_err(|_| StatusCode::BAD_REQUEST)?;

    let period = if dep_time.hour() < 13 {
        "morning"
    } else {
        "evening"
    };
    // Сортируем по минутам с начала суток (от 0 до 1440), чтобы кастомный рейс встал точно по времени
    let sort_order = (dep_time.hour() * 60 + dep_time.minute()) as i32;
    let uid_short: String = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect();
    let shift_group = format!("custom_{}", uid_short);

    let (slot_id,): (i32,) = sqlx::query_as(
        "INSERT INTO slots (ride_date, shift_group, period, departure_time, direction, sort_order)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING id",
    )
    .bind(payload.ride_date)
    .bind(&shift_group)
    .bind(period)
    .bind(dep_time)
    .bind(dir)
    .bind(sort_order)
    .fetch_one(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    if let Some(ref p_name) = payload.passenger_name {
        let trimmed = p_name.trim();
        if !trimmed.is_empty() {
            let final_name = if trimmed.ends_with("[R]") {
                trimmed.to_string()
            } else {
                format!("{} [R]", trimmed)
            };
            let tok = payload.device_token.unwrap_or_else(Uuid::new_v4);
            let _ = sqlx::query(
                "INSERT INTO bookings (slot_id, display_text, device_token) VALUES ($1, $2, $3)",
            )
            .bind(slot_id)
            .bind(&final_name)
            .bind(tok)
            .execute(&state.db)
            .await;
        }
    }

    let _ = state.tx.send("updated".to_string());
    Ok(StatusCode::CREATED)
}

async fn delete_custom_slot(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i32>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let session = resolve_auth(&state, &headers).await?;
    if session.role != "superadmin" && session.role != "reception" {
        return Err(StatusCode::FORBIDDEN);
    }

    let res = sqlx::query("DELETE FROM slots WHERE id = $1 AND shift_group LIKE 'custom_%'")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    if res.rows_affected() > 0 {
        let _ = state.tx.send("updated".to_string());
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

#[derive(Deserialize)]
struct PushSubscribeReq {
    subscription: serde_json::Value,
    employee_id: Option<i32>,
    device_token: Option<Uuid>,
}

async fn push_subscribe(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<PushSubscribeReq>,
) -> Result<StatusCode, StatusCode> {
    let sub = &payload.subscription;
    let endpoint = sub["endpoint"].as_str().ok_or(StatusCode::BAD_REQUEST)?;
    let p256dh = sub["keys"]["p256dh"]
        .as_str()
        .ok_or(StatusCode::BAD_REQUEST)?;
    let auth = sub["keys"]["auth"]
        .as_str()
        .ok_or(StatusCode::BAD_REQUEST)?;

    sqlx::query(
        "INSERT INTO web_push_subscriptions (endpoint, p256dh, auth, employee_id, device_token)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (endpoint) DO UPDATE SET
           p256dh = EXCLUDED.p256dh,
           auth = EXCLUDED.auth,
           employee_id = COALESCE(EXCLUDED.employee_id, web_push_subscriptions.employee_id),
           updated_at = NOW()",
    )
    .bind(endpoint)
    .bind(p256dh)
    .bind(auth)
    .bind(payload.employee_id)
    .bind(payload.device_token)
    .execute(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(StatusCode::OK)
}

async fn auto_depart_yandex(
    pool: &PgPool,
    tx: &broadcast::Sender<String>,
    fcm: &Arc<fcm::FcmSender>,
) {
    // 1. Уже существующие Яндекс-машины, которые ещё не уехали,
    //    а время выезда слота прошло > 5 минут по Москве
    let rows: Vec<(i32, i32, String)> = sqlx::query_as(
        "SELECT v.id, v.slot_id, v.title
         FROM assigned_vehicles v
         JOIN slots s ON v.slot_id = s.id
         WHERE v.driver_type = 'yandex'
           AND v.status <> 'departed'
           AND (s.ride_date + s.departure_time) < (NOW() AT TIME ZONE 'Europe/Moscow') - INTERVAL '5 minutes'",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut changed = false;

    for (veh_id, slot_id, title) in rows {
        // updated_at = время выезда слота + 5 минут (а не NOW())
        let res = sqlx::query(
            "UPDATE assigned_vehicles v
             SET status = 'departed',
                 updated_at = (SELECT s.ride_date + s.departure_time + INTERVAL '5 minutes'
                               FROM slots s WHERE s.id = v.slot_id)
             WHERE v.id = $1 AND v.status <> 'departed'",
        )
        .bind(veh_id)
        .execute(pool)
        .await;

        let ok = res.map(|r| r.rows_affected() > 0).unwrap_or(false);
        if !ok {
            continue;
        }
        changed = true;

        // Закрываем departed_at в журнале: ride_date + slot_time + 5 минут
        if let Ok(Some((ride_date, shift_group, dep_time, direction))) =
            sqlx::query_as::<_, (NaiveDate, String, NaiveTime, String)>(
                "SELECT ride_date, shift_group, departure_time, direction FROM slots WHERE id = $1",
            )
            .bind(slot_id)
            .fetch_optional(pool)
            .await
        {
            let departed_dt = ride_date.and_time(dep_time) + Duration::minutes(5);

            let _ = sqlx::query(
                "UPDATE trip_logs SET departed_at = $1
                 WHERE ride_date = $2 AND shift_group = $3 AND slot_time = $4 AND direction = $5
                   AND event_type = 'yago_taxi' AND departed_at IS NULL",
            )
            .bind(departed_dt)
            .bind(ride_date)
            .bind(&shift_group)
            .bind(dep_time.format("%H:%M").to_string())
            .bind(&direction)
            .execute(pool)
            .await;
        }

        // Push пассажирам
        let fcm_clone = fcm.clone();
        let db_clone = pool.clone();
        let push_title = "🏁 Машина отправилась";
        let push_body = title.clone();
        tokio::spawn(async move {
            fcm_clone
                .notify_slot_passengers(&db_clone, slot_id, push_title, &push_body)
                .await;
        });

        tracing::info!(
            "auto-departed yandex vehicle {} in slot {}",
            veh_id,
            slot_id
        );
    }

    // 2. Случаи, когда Ya.Go СМС отмечен, но номер такси так и не вписан
    //    (нет assigned_vehicles с driver_type = 'yandex'), а выезд прошёл > 5 минут
    let missing_slots: Vec<(i32, NaiveDate, String, NaiveTime, String)> = sqlx::query_as(
        "SELECT s.id, s.ride_date, s.shift_group, s.departure_time, s.direction
         FROM slots s
         WHERE (s.ride_date + s.departure_time) < (NOW() AT TIME ZONE 'Europe/Moscow') - INTERVAL '5 minutes'
           AND EXISTS (
             SELECT 1 FROM bookings b
             WHERE b.slot_id = s.id AND b.has_yandex_sms = TRUE
           )
           AND NOT EXISTS (
             SELECT 1 FROM assigned_vehicles v
             WHERE v.slot_id = s.id AND v.driver_type = 'yandex'
           )",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    for (slot_id, ride_date, shift_group, dep_time, direction) in missing_slots {
        // Создаём запись такси со статусом departed, updated_at = выезд + 5 мин
        let _ = sqlx::query(
            "INSERT INTO assigned_vehicles (slot_id, driver_type, title, details, status, updated_at)
             VALUES ($1, 'yandex', 'Яндекс Такси', 'Номер не вписан', 'departed',
                     (SELECT ride_date + departure_time + INTERVAL '5 minutes'
                      FROM slots WHERE id = $1))",
        )
        .bind(slot_id)
        .execute(pool)
        .await;

        // Закрываем departed_at в журнале: ride_date + slot_time + 5 минут
        let departed_dt = ride_date.and_time(dep_time) + Duration::minutes(5);

        let _ = sqlx::query(
            "UPDATE trip_logs SET departed_at = $1
             WHERE ride_date = $2 AND shift_group = $3 AND slot_time = $4 AND direction = $5
               AND event_type = 'yago_taxi' AND departed_at IS NULL",
        )
        .bind(departed_dt)
        .bind(ride_date)
        .bind(&shift_group)
        .bind(dep_time.format("%H:%M").to_string())
        .bind(&direction)
        .execute(pool)
        .await;

        tracing::info!(
            "auto-created departed yandex vehicle for slot {} (no details)",
            slot_id
        );
        changed = true;
    }

    if changed {
        let _ = tx.send("updated".to_string());
    }
}
