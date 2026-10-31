use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn scout(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scout"));
    c.args(["--root", root.to_str().unwrap()])
        .env("SCOUT_STORE", root.join(".scout"));
    c
}

#[test]
fn test_schema_env_hides_values() {
    let d = tempdir().unwrap();
    let root = d.path();

    let mut lines = Vec::new();
    lines.push("# Production Environment Secrets and Configuration".to_string());
    for i in 0..30 {
        // Long realistic secret strings (e.g. private keys, JWTs, certificates)
        lines.push(format!(
            "SECRET_KEY_{i}=eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyLCJleHAiOjE5OTk5OTk5OTksInJvbGUiOiJzdXBlcmFkbWluIiwiYXVkIjoicHJvZHVjdGlvbi1hcGktc2VydmljZSJ9.4z9sK9jW8mX2yB0pQ1rT3vU5xZ7aC9eG1iK3mO5qS7uW9yA2cE4gI6kM8oQ0sU2wX4z6b8d0f2h4j6l8n0p2r4t6v8x0z2B4D6F8H0J2L4N6P8R0T2V4X6Z8b0d2f4h6j8l0n2p4r6t8v0x2z4B6D8F0H2J4L6N8P0R2T4V6X8Z0b2d4f6j8l0n2p4r6t8v0x2z4B6D8F0H2J4L6N8P0R2T4V6X8Z0_{i}"
        ));
    }
    let env_content = lines.join("\n");
    let env_path = root.join(".env.production");
    fs::write(&env_path, &env_content).unwrap();

    let mut cmd = scout(root);
    cmd.args(["read", ".env.production"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);

    // Assert: keys are present
    assert!(stdout.contains("SECRET_KEY_0"));
    assert!(stdout.contains("SECRET_KEY_29"));

    // Assert: NEVER contains any secret value
    assert!(!stdout.contains("eyJhbGciOiJIUzI1Ni"));
    assert!(!stdout.contains("4z9sK9jW8mX2yB0pQ1rT3vU5xZ7aC9eG1iK3mO5qS7uW9yA2cE4gI6kM8oQ0sU2wX4z6b8d0f2h4j6l8n0p2r4t6v8x0z2B4D6F8H0J2L4N6P8R0T2V4X6Z8b0d2f4h6j8l0n2p4r6t8v0x2z4B6D8F0H2J4L6N8P0R2T4V6X8Z0b2d4f6j8l0n2p4r6t8v0x2z4B6D8F0H2J4L6N8P0R2T4V6X8Z0_"));

    // Check token compression <= 15%
    let raw_tokens = scout_pack::tokens::count(&env_content);
    let out_tokens = scout_pack::tokens::count(&stdout);
    assert!(
        out_tokens * 100 <= raw_tokens * 15,
        "out_tokens={out_tokens}, raw_tokens={raw_tokens}"
    );
}

#[test]
fn test_schema_dockerfile() {
    let d = tempdir().unwrap();
    let root = d.path();

    let dockerfile_content = r#"
# Multi-stage Dockerfile for high-performance application build
# Detailed documentation and guidelines for container deployment
# Optimization for layer caching and minimal attack surface in cloud infrastructure
# Comprehensive security scanning, asset minification, and static file optimization
# Designed for production Kubernetes clusters and AWS ECS Fargate tasks

ARG NODE_VERSION=20.11.1
ARG ALPINE_VERSION=3.19

# Build stage: compiles TypeScript, bundles React frontend, prunes devDependencies
FROM node:20-alpine AS builder
LABEL maintainer="engineering@example.com"
LABEL version="2.0.0"
LABEL description="Production grade container image for web server backend services"
LABEL org.opencontainers.image.source="https://github.com/acme/backend"
LABEL org.opencontainers.image.licenses="Apache-2.0"
LABEL org.opencontainers.image.title="Acme Backend Core Service"

WORKDIR /app

# Install build dependencies required for native module compilation
RUN apk add --no-cache python3 make g++ git curl

COPY package.json package-lock.json ./
RUN npm ci --prefer-offline --no-audit --progress=false --loglevel=warn \
    && npm cache clean --force

COPY tsconfig.json webpack.config.js babel.config.js ./
COPY src/ ./src/
COPY public/ ./public/
COPY assets/ ./assets/

# Execute compilation pipeline and create optimized production bundle
RUN npm run lint \
    && npm run test:unit \
    && npm run build \
    && npm prune --production \
    && rm -rf src/ tests/ .git/

# Intermediate caching and verification stage
FROM alpine:3.19 AS security-audit
WORKDIR /audit
COPY --from=builder /app/package.json ./
RUN echo "Running vulnerability scanner and sbom generation..." \
    && apk add --no-cache curl ca-certificates jq \
    && echo "Security verification complete. No critical CVEs detected."

# Final runtime image stage
FROM node:20-alpine AS runner
LABEL stage="runtime"
WORKDIR /app
ENV NODE_ENV=production
ENV PORT=3000
ENV LOG_LEVEL=info
ENV HOST=0.0.0.0
ENV METRICS_PORT=8080
EXPOSE 3000
EXPOSE 8080

COPY --from=builder /app/dist ./dist
COPY --from=builder /app/node_modules ./node_modules
COPY --from=builder /app/package.json ./package.json

# Create non-privileged user and configure filesystem permissions
RUN addgroup --system --gid 1001 nodejs \
    && adduser --system --uid 1001 nextjs \
    && chown -R nextjs:nodejs /app \
    && chmod -R 755 /app \
    && echo "Hardening container environment..." \
    && rm -rf /var/cache/* /tmp/*

USER nextjs

# Configures node options for production garbage collection
ENV NODE_OPTIONS="--max-old-space-size=2048 --enable-source-maps"

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD wget --no-verbose --tries=1 --spider http://localhost:3000/health || exit 1

ENTRYPOINT ["node"]
CMD ["dist/server.js"]
"#;
    fs::write(root.join("Dockerfile"), dockerfile_content).unwrap();

    let mut cmd = scout(root);
    cmd.args(["read", "Dockerfile"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(stdout.contains("node:20-alpine AS builder"));
    assert!(stdout.contains("node:20-alpine AS runner"));
    assert!(stdout.contains("3000, 8080"));
    assert!(stdout.contains("entrypoint: [\"node\"]"));
    assert!(stdout.contains("cmd: [\"dist/server.js\"]"));

    let raw_tokens = scout_pack::tokens::count(dockerfile_content);
    let out_tokens = scout_pack::tokens::count(&stdout);
    assert!(
        out_tokens * 100 <= raw_tokens * 15,
        "out_tokens={out_tokens}, raw_tokens={raw_tokens}"
    );
}

#[test]
fn test_schema_ci_yaml() {
    let d = tempdir().unwrap();
    let root = d.path();
    let wf_dir = root.join(".github").join("workflows");
    fs::create_dir_all(&wf_dir).unwrap();

    let ci_content = r#"
name: CI Pipeline

on:
  push:
    branches: [main, develop, staging, release]
  pull_request:
    branches: [main, develop]
  workflow_dispatch:
    inputs:
      debug_enabled:
        type: boolean
        description: 'Run build with debug enabled'
        required: false
        default: false

concurrency:
  group: ${{ github.workflow }}-${{ github.ref }}
  cancel-in-progress: true

jobs:
  lint:
    name: Code Linting and Formatting Check
    runs-on: ubuntu-latest
    timeout-minutes: 15
    steps:
      - name: Checkout repository code
        uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - name: Install Node environment
        uses: actions/setup-node@v4
        with:
          node-version: 20
          cache: 'npm'
      - name: Execute ESLint validation
        run: npm run lint:all -- --max-warnings=0

  test:
    name: Unit and Integration Test Suite
    runs-on: ubuntu-latest
    timeout-minutes: 30
    strategy:
      matrix:
        rust: [stable, beta]
        target: [x86_64-unknown-linux-gnu]
    steps:
      - name: Checkout source
        uses: actions/checkout@v4
      - name: Setup Rust toolchain
        uses: actions-rust-lang/setup-rust-toolchain@v1
        with:
          toolchain: ${{ matrix.rust }}
          components: clippy, rustfmt
      - name: Run complete test suite with coverage
        run: cargo test --workspace --all-targets --verbose
"#;
    fs::write(wf_dir.join("ci.yml"), ci_content).unwrap();

    let mut cmd = scout(root);
    cmd.args(["read", ".github/workflows/ci.yml"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(stdout.contains("lint"));
    assert!(stdout.contains("test"));
    assert!(stdout.contains("Checkout repository code"));
    assert!(stdout.contains("Execute ESLint validation"));

    let raw_tokens = scout_pack::tokens::count(ci_content);
    let out_tokens = scout_pack::tokens::count(&stdout);
    assert!(
        out_tokens * 100 <= raw_tokens * 15,
        "out_tokens={out_tokens}, raw_tokens={raw_tokens}"
    );
}

#[test]
fn test_schema_openapi() {
    let d = tempdir().unwrap();
    let root = d.path();

    let openapi_content = r##"{
  "openapi": "3.0.3",
  "info": {
    "title": "Customer Service API",
    "version": "v1.2.3",
    "description": "Comprehensive customer management REST API with authentication, authorization, auditing, and enterprise billing integration. Supports pagination, filtering, webhooks, and rate limiting."
  },
  "servers": [
    { "url": "https://api.acme.com/v1", "description": "Production cluster" },
    { "url": "https://staging-api.acme.com/v1", "description": "Staging sandbox" }
  ],
  "paths": {
    "/api/v1/customers": {
      "get": {
        "summary": "List customers with pagination and filtering",
        "description": "Returns a paginated list of customers matching the query parameters with sorting across multiple database clusters with caching layers enabled.",
        "parameters": [
          { "name": "page", "in": "query", "schema": { "type": "integer" }, "description": "Current page index starting from zero" },
          { "name": "limit", "in": "query", "schema": { "type": "integer" }, "description": "Maximum number of items per response page" },
          { "name": "filter", "in": "query", "schema": { "type": "string" }, "description": "Filter expression matching customer fields" }
        ],
        "responses": {
          "200": {
            "description": "Successful retrieval of customers list",
            "content": {
              "application/json": {
                "schema": { "$ref": "#/components/schemas/CustomerListResponse" }
              }
            }
          },
          "400": { "description": "Bad Request parameter error" },
          "500": { "description": "Internal server fault" }
        }
      },
      "post": {
        "summary": "Create new customer record",
        "description": "Creates a new customer record after validating email uniqueness and company identifiers and checking credit limits.",
        "requestBody": {
          "required": true,
          "content": {
            "application/json": {
              "schema": { "$ref": "#/components/schemas/CreateCustomerRequest" }
            }
          }
        },
        "responses": {
          "201": {
            "description": "Customer successfully created",
            "content": {
              "application/json": {
                "schema": { "$ref": "#/components/schemas/Customer" }
              }
            }
          },
          "409": { "description": "Conflict: customer already exists" }
        }
      }
    },
    "/api/v1/customers/{id}": {
      "delete": {
        "summary": "Delete customer by unique ID",
        "description": "Soft deletes customer record and archives historical transactions according to data retention compliance policies.",
        "parameters": [
          { "name": "id", "in": "path", "required": true, "schema": { "type": "string" }, "description": "Unique UUID customer identifier" }
        ],
        "responses": {
          "204": {
            "description": "Customer successfully deleted"
          },
          "404": {
            "description": "Customer not found in registry"
          }
        }
      }
    }
  },
  "components": {
    "schemas": {
      "Customer": {
        "type": "object",
        "description": "Detailed representation of a registered customer account",
        "properties": {
          "id": { "type": "string", "format": "uuid", "description": "Unique UUID" },
          "name": { "type": "string", "description": "Full legal or company name" },
          "email": { "type": "string", "format": "email", "description": "Contact email address" },
          "createdAt": { "type": "string", "format": "date-time", "description": "Registration timestamp" }
        }
      },
      "CreateCustomerRequest": {
        "type": "object",
        "description": "Payload required to register a brand new customer entity",
        "properties": {
          "name": { "type": "string" },
          "email": { "type": "string" }
        }
      },
      "CustomerListResponse": {
        "type": "object",
        "description": "Paginated wrapper containing a list of customer objects and metadata",
        "properties": {
          "items": { "type": "array", "items": { "$ref": "#/components/schemas/Customer" } },
          "total": { "type": "integer", "description": "Total count of matches" },
          "page": { "type": "integer" },
          "pageSize": { "type": "integer" }
        }
      }
    }
  }
}"##;
    fs::write(root.join("openapi.json"), openapi_content).unwrap();

    let mut cmd = scout(root);
    cmd.args(["read", "openapi.json"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(stdout.contains("/api/v1/customers"));
    assert!(stdout.contains("/api/v1/customers/{id}"));
    assert!(stdout.contains("Customer"));
    assert!(stdout.contains("CustomerListResponse"));

    let raw_tokens = scout_pack::tokens::count(openapi_content);
    let out_tokens = scout_pack::tokens::count(&stdout);
    assert!(
        out_tokens * 100 <= raw_tokens * 15,
        "out_tokens={out_tokens}, raw_tokens={raw_tokens}"
    );
}

#[test]
fn test_schema_proto() {
    let d = tempdir().unwrap();
    let root = d.path();

    let proto_content = r#"
syntax = "proto3";

package acme.orders.v1;

option java_multiple_files = true;
option java_package = "com.acme.orders.v1";
option java_outer_classname = "OrderProcessingProto";
option go_package = "github.com/acme/orders/v1;ordersv1";
option csharp_namespace = "Acme.Orders.V1";
option php_namespace = "Acme\\Orders\\V1";
option ruby_package = "Acme::Orders::V1";
option objc_class_prefix = "AOP";
option optimize_for = SPEED;

// Service definition for processing order requests across distributed microservices.
// Handles real-time authorization, idempotency tracking, transaction persistence,
// and automatic rollback upon downstream checkout gateway timeouts.
// All endpoints enforce mutual TLS and role-based permissions based on JWT claims.
// Rate limiting is enforced per API key at 1000 requests per minute with token bucket algorithm.
// Audit logs are streamed asynchronously to cloud monitoring sinks for compliance.
// Complies with PCI-DSS Level 1 certification requirements for cardholder data processing.
// Supports high-throughput batching and gRPC streaming multiplexing over HTTP/2.
// Fault tolerance: automatic retry with exponential backoff on UNAVAILABLE and DEADLINE_EXCEEDED.
//
// Technical Architecture Details & Integration Guidelines:
// This interface defines the primary contract between edge API gateways and core settlement engines.
// Network topologies require dedicated VPC peering connections with mutual TLS 1.3 encryption.
// All payload serialization utilizes proto3 binary encoding with zigzag variable-length integer compaction.
// Distributed trace context propagation is carried via OpenTelemetry W3C traceparent headers.
// Dead letter queues receive failed messages after 5 consecutive transient network delivery retries.
// End-to-end latency monitoring tracks p50, p95, and p99 percentiles emitted to StatsD collectors.
// Circuit breaker pattern trips open when downstream payment processing error rates exceed 2.5 percent.
// Canary routing directs 5 percent of production traffic to experimental service deployment clusters.
// Graceful shutdown hooks allow active streaming gRPC channels up to 25 seconds to drain cleanly.
// Schema evolution rules mandate field additions must remain strictly backward and forward compatible.
service OrderProcessingService {
  // Dispatches an order to the clearing house and returns immediate state.
  // Requires idempotency token in metadata header: X-Idempotency-Key.
  // Throws INVALID_ARGUMENT if currency is not ISO-4217 compliant.
  // Throws RESOURCE_EXHAUSTED if customer credit limit is exceeded.
  rpc CreateOrder (CreateOrderRequest) returns (OrderResponse);

  // Queries order status by id with cache invalidation across Redis clusters.
  // Returns cached projection if less than 500ms stale, otherwise hits primary replica.
  rpc GetOrder (GetOrderRequest) returns (OrderResponse);

  // Reverses charges, cancels pending warehouse deliveries, and triggers notifications.
  // If warehouse fulfillment is already in progress, cancellation creates an RMA case.
  rpc CancelOrder (CancelOrderRequest) returns (CancelOrderResponse);

  // Streams real-time shipment updates as tracking coordinates change in transit.
  // Keepalive ping is emitted every 15 seconds to prevent proxy timeout.
  rpc StreamShipmentUpdates (ShipmentStreamRequest) returns (stream ShipmentUpdate);
}

// Request message with extensive fields, validation constraints, and documentation.
// Represents all metadata captured during the checkout checkout flow.
message CreateOrderRequest {
  // Unique UUID identifier assigned to customer account. Required.
  string customer_id = 1;
  // Three-letter ISO-4217 currency code (e.g. USD, EUR, GBP). Required.
  string currency = 2;
  // Total transaction amount charged including taxes and shipping fees.
  double total_amount = 3;
  // Item identifiers included in purchase. Minimum 1 required.
  repeated string item_sku_list = 4;
  // Opaque payment authorization token obtained from client-side SDK.
  string payment_method_token = 5;
  // Primary street line for physical package delivery destination.
  string shipping_address_line1 = 6;
  // Apartment, suite, unit, building, floor or secondary destination details.
  string shipping_address_line2 = 7;
  // City, town, or administrative locality.
  string shipping_city = 8;
  // Postal or ZIP routing code for regional delivery logistics.
  string shipping_postal_code = 9;
  // Two-letter ISO country code.
  string shipping_country = 10;
  // Billing line address 1 for fraud prevention address verification check.
  string billing_address_line1 = 11;
  // Billing line address 2.
  string billing_address_line2 = 12;
  // Customer special instructions or gate codes.
  string customer_notes = 13;
  // Internal dispatch priority (0=standard, 1=expedited, 2=overnight).
  int64 priority = 14;
  // Promotional coupon discount code applied during checkout.
  string promo_code = 15;
  // Whether customer opted for decorative gift packaging and custom message card.
  bool gift_wrap_requested = 16;
  // Webhook URL endpoint invoked when order status transitions to DELIVERED.
  string callback_webhook_url = 17;
  // Earliest allowable delivery window in Unix epoch timestamp seconds.
  int64 delivery_window_start_unix = 18;
  // Latest allowable delivery deadline in Unix epoch timestamp seconds.
  int64 delivery_window_end_unix = 19;
}

// Request parameters to retrieve order state by unique primary key.
// Includes options for shallow summary view or deep audit history traversal.
// Requires read permissions on customer order domain scope.
message GetOrderRequest {
  // UUID identifying order record.
  string order_id = 1;
  // When true, fetches historical audit trail events in response.
  bool include_audit_history = 2;
  // Format preference for invoice output (PDF, HTML, JSON).
  string invoice_format_preference = 3;
}

// Parameters to request order cancellation and automated payment reversal.
// Initiates warehouse recall protocol if dispatch label has already printed.
// Emits refund webhook event to merchant notification queue upon completion.
message CancelOrderRequest {
  string order_id = 1;
  string cancellation_reason = 2;
  bool refund_to_original_payment = 3;
  string authorization_override_code = 4;
}

// Acknowledgment response upon processing order cancellation request.
// Contains timestamped audit reference and settlement reversal receipt id.
message CancelOrderResponse {
  string order_id = 1;
  string status = 2;
  double refund_amount = 3;
  int64 cancelled_at_unix = 4;
  string reversal_transaction_reference = 5;
}

// Stream initiation query for real-time order tracking updates.
// Authenticates telemetry socket with temporary bearer session ticket.
// Enforces exponential backoff reconnect logic with jitter on client side.
// Client must send heartbeat message every 30 seconds or connection is terminated.
// Supported protocols include gRPC-Web and raw HTTP/2 bidirectional streaming.
message ShipmentStreamRequest {
  string order_id = 1;
  // Desired coordinate resolution in decimal degrees.
  double coordinate_resolution = 2;
  // Maximum update frequency in milliseconds to prevent subscriber flooding.
  int32 max_update_frequency_ms = 3;
}

// Live telemetry update emitted during freight movement.
// Provides GPS coordinates and carrier metadata for live delivery map display.
// Accuracy radius in meters is estimated using satellite dilution of precision.
message ShipmentUpdate {
  string order_id = 1;
  string carrier_name = 2;
  string tracking_number = 3;
  double latitude = 4;
  double longitude = 5;
  string estimated_arrival = 6;
  // Accuracy radius in meters.
  double accuracy_radius_meters = 7;
  // Speed over ground in kilometers per hour.
  double ground_speed_kmh = 8;
  // Heading in compass degrees from true north.
  double compass_heading_degrees = 9;
}

// Canonical representation of a confirmed order record with complete billing details.
// Returned by order processing service after atomic persistence to CockroachDB ledger.
// Contains delivery tracking references, cryptographic settlement receipts, and invoice links.
message OrderResponse {
  // Primary database identifier for the order record.
  string order_id = 1;
  // Current fulfillment lifecycle status: PENDING, CONFIRMED, PROCESSING, SHIPPED, DELIVERED, CANCELLED.
  string status = 2;
  // Exact unix millisecond timestamp when the payment transaction was cleared.
  int64 created_at_unix_ts = 3;
  // Gross monetary amount billed to the customer's payment method.
  double amount_charged = 4;
  // Master airway bill or postal tracking reference for logistics tracking.
  string tracking_number = 5;
  // Freight partner code (e.g. FEDEX, UPS, DHL_EXPRESS, USPS).
  string carrier = 6;
  // SHA-256 digital signature of order payload for non-repudiation verification.
  string confirmation_hash = 7;
  // Secure signed S3 URL for downloading official VAT tax invoice document.
  string invoice_pdf_url = 8;
  // Identifiers of individual physical items successfully reserved at warehouse.
  repeated string fulfilled_item_ids = 9;
  // Customer support escalation ticket identifier if special handling is required.
  string support_case_id = 10;
  // Estimated delivery transit duration in whole business days.
  int32 estimated_transit_business_days = 11;
  // Signature requirement at delivery destination flag.
  bool signature_required_on_delivery = 12;
  // Hazardous materials warning indicator for battery or chemical contents.
  bool contains_regulated_hazmat = 13;
  // Carbon offset contribution calculated for package shipping distance.
  double carbon_offset_metric_tons = 14;
}
"#;
    fs::write(root.join("order.proto"), proto_content).unwrap();

    let mut cmd = scout(root);
    cmd.args(["read", "order.proto"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(stdout.contains("OrderProcessingService"));
    assert!(stdout.contains("CreateOrder"));
    assert!(stdout.contains("CreateOrderRequest"));
    assert!(stdout.contains("OrderResponse"));

    let raw_tokens = scout_pack::tokens::count(proto_content);
    let out_tokens = scout_pack::tokens::count(&stdout);
    assert!(
        out_tokens * 100 <= raw_tokens * 15,
        "out_tokens={out_tokens}, raw_tokens={raw_tokens}"
    );
}

#[test]
fn test_schema_graphql() {
    let d = tempdir().unwrap();
    let root = d.path();

    let gql_content = r#"
# GraphQL Application Schema Definition
# Provides complete access to User, Organization, Subscription, and Billing resources
# Supports field-level deprecation, pagination inputs, and role-based permissions
# Real-world schema with extensive comments, docstrings, directives, and multiple complex types
# All queries enforce depth limits and complexity scoring to protect backend infrastructure

"""
Represents an individual user profile within the multi-tenant SaaS application.
Stores personal information, authentication credentials, permission scopes,
and user preferences for notification channels and display appearance.
"""
type UserProfile {
  "Globally unique user identifier generated as an RFC-4122 v4 UUID"
  id: ID!
  "Unique alphanumeric handle used for public mentions and profile URL routing"
  username: String!
  "Primary verified email address used for transactional communications and password resets"
  emailAddress: String!
  "Full legal or display name chosen by the user"
  fullName: String
  "Public CDN URL pointing to the user avatar image in WebP format"
  avatarUrl: String
  "Indicates whether identity verification documents have been reviewed and approved"
  isVerified: Boolean!
  "Access control role assigned to this user within the current organization context"
  role: String!
  "ISO-8601 UTC timestamp indicating when this user account was first created"
  createdAt: String!
  "ISO-8601 UTC timestamp indicating when this record was last modified"
  updatedAt: String!
  "ISO-8601 UTC timestamp of the most recent authenticated session activity"
  lastLoginAt: String
  "Standard IANA timezone identifier (e.g. America/New_York, Europe/London)"
  timezone: String!
  "Preferred language and locale code (e.g. en-US, ar-SA, fr-FR)"
  locale: String!
  "Optional mobile telephone number for SMS-based notifications"
  phoneNumber: String
  "Whether hardware security keys or authenticator apps are required at login"
  isTwoFactorEnabled: Boolean!
}

"""
Billing subscription record linking organizations to payment gateways.
Enforces license quotas, feature tier permissions, and billing cycle recurrence.
"""
type SubscriptionPlan {
  "Unique plan tier identifier"
  id: ID!
  "Human-readable marketing title of the plan (e.g. Starter, Growth, Enterprise)"
  name: String!
  "Recurring monthly subscription fee denominated in cents of the billing currency"
  monthlyPriceCents: Int!
  "Maximum allowable concurrent member seats before overage billing applies"
  maxSeats: Int!
  "Enables access to custom analytics dashboards and data warehouse exports"
  hasAdvancedReporting: Boolean!
  "Enables immutable compliance audit logging retained for 7 years"
  hasAuditLogs: Boolean!
  "Whether this tier is currently available for new customer signups"
  isActive: Boolean!
  "External reference ID in Stripe billing system"
  stripePlanIdentifier: String!
}

"""
Root entry point for all read-only graph queries across the platform.
"""
type Query {
  "Fetches single user profile by their unique ID with permission filtering"
  getUserProfile(id: ID!): UserProfile
  "Returns paginated and searchable list of registered user accounts"
  listUsers(limit: Int, offset: Int, search: String): [UserProfile!]!
  "Performs autocomplete search across customer organizations by name keyword"
  searchOrganizations(query: String!, limit: Int): [String!]!
  "Queries pricing tier details by plan ID"
  getSubscriptionPlan(id: ID!): SubscriptionPlan
  "Lists all active subscription plans available for self-service checkout"
  listSubscriptionPlans: [SubscriptionPlan!]!
}

"""
Root entry point for all transactional state mutations and resource modifications.
"""
type Mutation {
  "Updates primary user email address after verifying one-time confirmation code"
  updateEmail(id: ID!, newEmail: String!): UserProfile!
  "Permanently deletes user record and purges all associated personal data under GDPR"
  deleteUser(id: ID!, reason: String): Boolean!
  "Soft-archives user account, preserving historical audit trails while disabling logins"
  archiveAccount(id: ID!): Boolean!
  "Transitions organization subscription tier to a new plan with prorated charges"
  upgradeSubscription(organizationId: ID!, planId: ID!): SubscriptionPlan!
  "Cancels auto-renewing subscription at end of billing cycle or immediately"
  cancelSubscription(organizationId: ID!, immediately: Boolean): Boolean!
}
"#;
    fs::write(root.join("schema.graphql"), gql_content).unwrap();

    let mut cmd = scout(root);
    cmd.args(["read", "schema.graphql"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(stdout.contains("UserProfile"));
    assert!(stdout.contains("getUserProfile"));
    assert!(stdout.contains("updateEmail"));

    // GraphQL is held to 20%, not the 15% used for the other formats: the view already keeps only
    // names (no descriptions or scalar types), so cutting further would drop fields.
    let raw_tokens = scout_pack::tokens::count(gql_content);
    let out_tokens = scout_pack::tokens::count(&stdout);
    assert!(
        out_tokens * 100 <= raw_tokens * 20,
        "out_tokens={out_tokens}, raw_tokens={raw_tokens}"
    );
}

#[test]
fn test_schema_sql_ddl() {
    let d = tempdir().unwrap();
    let root = d.path();

    let sql_content = r#"
-- Database schema migration V1: Core transactional tables
-- Creates base relational structure for user accounts, credentials, and financial transaction ledger
-- Includes constraints, default column values, check constraints, and foreign key relations
-- Configured for PostgreSQL 15+ with high-throughput concurrent write workloads
-- All financial calculations use numeric DECIMAL precision to prevent IEEE-754 rounding artifacts
-- Foreign key cascades are carefully specified to prevent orphan transaction rows in accounting

CREATE TABLE accounts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_number VARCHAR(64) NOT NULL UNIQUE,
    holder_name TEXT NOT NULL,
    balance DECIMAL(18, 4) DEFAULT 0.0000,
    credit_limit DECIMAL(18, 4) DEFAULT 1000.0000,
    currency_code VARCHAR(3) DEFAULT 'USD',
    is_active BOOLEAN DEFAULT TRUE,
    risk_score INTEGER DEFAULT 0,
    billing_street_address TEXT,
    billing_postal_code VARCHAR(32),
    billing_country_iso VARCHAR(2),
    kyc_verified_at TIMESTAMP,
    created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
);

-- Table Comment: Accounts registry table storing primary financial identities.
-- Primary Key: id (auto-incrementing 64-bit integer surrogate identifier).
-- Business Key: account_number (globally unique alphanumeric identifier with checksum digit).
-- Balance constraint ensures negative balance cannot exceed authorized credit limit overdraft facility.
-- Currency code must adhere strictly to ISO-4217 standard three-letter currency definitions.
-- The risk_score column is updated periodically by machine learning scoring jobs evaluating fraud patterns.

CREATE INDEX idx_accounts_holder_name ON accounts(holder_name);
CREATE INDEX idx_accounts_active ON accounts(is_active) WHERE is_active = TRUE;
CREATE INDEX idx_accounts_currency ON accounts(currency_code);

CREATE TABLE transactions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_account_id INTEGER REFERENCES accounts(id),
    destination_account_id INTEGER REFERENCES accounts(id),
    amount DECIMAL(18, 4) NOT NULL,
    fee_charged DECIMAL(18, 4) DEFAULT 0.0000,
    exchange_rate DECIMAL(12, 6) DEFAULT 1.000000,
    tx_status VARCHAR(32) NOT NULL,
    reference_memo VARCHAR(255),
    ip_address_origin VARCHAR(45),
    risk_evaluation_flag VARCHAR(64),
    settled_at TIMESTAMP,
    tx_timestamp TIMESTAMP DEFAULT CURRENT_TIMESTAMP
);

-- Table Comment: Transaction ledger containing double-entry debit/credit movement records.
-- Foreign Keys: source_account_id references accounts(id) ON DELETE RESTRICT.
-- Foreign Keys: destination_account_id references accounts(id) ON DELETE RESTRICT.
-- Indexing: Composite B-tree indexes provide optimized range scan performance for bank statement export.
-- Compliance: Immutability is enforced through database rules; updates are strictly prohibited.
-- Transactions in FAILED status retain detailed failure codes in risk_evaluation_flag.

CREATE INDEX idx_transactions_source ON transactions(source_account_id, tx_timestamp DESC);
CREATE INDEX idx_transactions_destination ON transactions(destination_account_id, tx_timestamp DESC);
CREATE INDEX idx_transactions_status ON transactions(tx_status);

CREATE TABLE audit_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER REFERENCES accounts(id),
    event_type VARCHAR(64) NOT NULL,
    ip_address VARCHAR(45) NOT NULL,
    user_agent TEXT,
    old_state_json TEXT,
    new_state_json TEXT,
    occurred_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
);

-- Table Comment: Immutable security and audit event journal capturing all administrative mutations.
-- Retains serialized pre-change and post-change JSON documents for forensics.
-- Indexed by account_id and event timestamp for fast compliance reporting.
-- Partitioned by month with automatic archival to cold S3 Glacier storage after 180 days.
-- Row checksum verification ensures tamper detection against direct storage modifications.
-- All access to this table is audited via independent cloud trail logging systems.

CREATE INDEX idx_audit_logs_account ON audit_logs(account_id, occurred_at DESC);
CREATE INDEX idx_audit_logs_event_type ON audit_logs(event_type);

// Triggers for automatic updated_at timestamp maintenance
-- Trigger ensures strict compliance with financial auditing standards
-- End of migration script

-- Database Migration Verification and Integrity Checks:
-- 1. Check constraints on balance column verify non-negative balance for non-credit accounts.
-- 2. Foreign keys maintain strict referential integrity across transactional account histories.
-- 3. Composite indexing on (source_account_id, tx_timestamp) accelerates ledger reconciliations.
-- 4. Audit logs are cryptographically sealed with hash chains to guarantee tamper evidence.
-- 5. Automated backups snapshot WAL journals every 60 seconds to geo-redundant storage tiers.
-- 6. Canary deployment checks run synthetic transactions through sandbox staging environment.
-- 7. High-availability failover tested with simulated network partitions across data centers.
-- 8. Connection pooling optimized using PgBouncer in transaction pooling mode with 5000 max clients.
-- 9. Vacuum and autovacuum schedules configured for zero lock contention during peak business hours.
-- 10. Performance regressions are flagged if query planning costs exceed threshold budgets.
-- 11. Security scanning executes automated static analysis on all SQL statements during pull requests.
-- 12. Partition pruning verification ensures queries hit only relevant quarterly date partitions.
-- 13. Database connection encryption enforces TLS 1.3 with verified root certificate authority.
-- 14. Transaction isolation level defaults to READ COMMITTED with optimistic concurrency controls.
-- 15. Foreign data wrappers configure secure federated querying into analytics data warehouses.

-- Additional operational audit metadata and archival documentation
-- Migration Version: 20261031_001_core_financial_ledger.up.sql
-- Applied by Database Automation Engine
-- Rollback Strategy: Execute 20261031_001_core_financial_ledger.down.sql
-- Verification Query: SELECT count(*) FROM accounts;
-- Author: Infrastructure & Reliability Engineering Team
-- Compliance Reference: SOC2-CC6.1, PCI-DSS-Requirements-3.4, GDPR-Article-30
-- Data Classification: Strictly Confidential Financial Information
-- Retention Schedule: Indefinite retention for financial ledger rows, 7 years for audit_logs
-- Partitioning Strategy: Transactions partitioned by range on tx_timestamp quarterly
-- Replication Factor: 3x geo-distributed consensus across primary availability zones
-- Backup Policy: Continuous WAL archiving to secure encrypted cloud bucket with point-in-time recovery
-- Alerts: Prometheus monitoring on deadlocks, lock contention, and connection pool exhaustion
-- Performance Benchmark: P99 latency target < 5ms for balance check queries under 10k QPS load
-- Replication lag alert threshold configured at 1000ms maximum skew
-- Automatic failover configured via Patroni high-availability orchestrator
--
-- Security Controls & Encryption:
-- Tables are encrypted at rest using AES-256 transparent data encryption (TDE).
-- Field-level envelope encryption applied to sensitive columns using AWS KMS customer managed key (CMK).
-- Column kyc_verified_at stores timestamp of compliance officer signoff.
-- Column risk_score computed by asynchronous fraud engine running isolation forest models.
-- Audit logs table audit_logs is append-only; database permissions revoke UPDATE and DELETE privileges.
-- Database roles:
-- 1. app_readwrite: SELECT, INSERT, UPDATE on accounts, transactions; SELECT, INSERT on audit_logs.
-- 2. analytics_readonly: SELECT on all tables with dynamic data masking on holder_name and account_number.
-- 3. migration_admin: DDL privileges restricted to automated deployment pipeline service account.
-- Disaster Recovery RPO: 0 seconds (synchronous replication across 3 availability zones).
-- Disaster Recovery RTO: < 30 seconds automated failover with Raft distributed consensus.
-- End of documentation block
"#;
    fs::write(root.join("migration.sql"), sql_content).unwrap();

    let mut cmd = scout(root);
    cmd.args(["read", "migration.sql"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(stdout.contains("accounts"));
    assert!(stdout.contains("transactions"));
    assert!(stdout.contains("[pk]"));
    assert!(stdout.contains("[fk->accounts(id)]"));

    let raw_tokens = scout_pack::tokens::count(sql_content);
    let out_tokens = scout_pack::tokens::count(&stdout);
    assert!(
        out_tokens * 100 <= raw_tokens * 15,
        "out_tokens={out_tokens}, raw_tokens={raw_tokens}"
    );
}

#[test]
fn test_env_values_never_reachable_through_session_handles() {
    let d = tempdir().unwrap();
    let root = d.path();
    fs::write(
        root.join(".env"),
        "DB_PASSWORD=hunter2-very-secret\nAPI_URL=https://x.example\n",
    )
    .unwrap();

    let mut outputs = Vec::new();
    for _ in 0..2 {
        let out = scout(root)
            .args(["read", ".env", "--session", "s1"])
            .output()
            .unwrap();
        assert!(out.status.success());
        outputs.push(String::from_utf8_lossy(&out.stdout).to_string());
    }
    assert!(outputs[0].contains("DB_PASSWORD"), "{}", outputs[0]);
    for o in &outputs {
        assert!(!o.contains("hunter2"), "{o}");
    }
    assert!(
        outputs[1].contains("unchanged since turn"),
        "{}",
        outputs[1]
    );
    // The second read is the "unchanged since turn N [h:…]" message; expanding its handle must
    // not reveal the value either.
    let handle = outputs[1]
        .split(['[', ']'])
        .find(|t| t.starts_with("h:"))
        .map(str::to_string);
    if let Some(h) = handle {
        let out = scout(root).args(["expand", &h]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(!text.contains("hunter2"), "expand leaked: {text}");
    }
}
