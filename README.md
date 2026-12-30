# Gym Class Booking

A small gym class booking and timetable web app, written entirely in Rust. It is a demo of how to build a web application that resists common cyberattacks, including automated ones.

> **Status:** early development. The server runs and shows its home page; login and bookings are not built yet. See [progress](docs/PROGRESS.md).

## About

The app is for a single gym with three kinds of user:

- **Owner:** manages classes, schedules, trainers, members, bookings and attendance.
- **Trainer:** sees their assigned sessions and records attendance.
- **Member:** browses the timetable and manages their own bookings.

The owner creates all accounts; there is no public sign-up.

Security is part of the design rather than an add-on. The aim is for each protection to be backed by a test. No application is immune to attack, and this one does not claim to be.

## Setup

You need the latest stable [Rust](https://rustup.rs) and a C compiler, which is used to build SQLite.

```bash
git clone https://github.com/SyedAnees21/Booking-Demo.git
cd Booking-Demo
cargo run -- init-db
cargo run
```

Then open <http://127.0.0.1:3000>. `init-db` creates the database and is needed only once.

To run the tests:

```bash
cargo test
```

To check formatting and lints before every commit, turn on the Git hook once. It needs the nightly formatter:

```bash
rustup toolchain install nightly --profile minimal --component rustfmt
git config core.hooksPath .githooks
```
