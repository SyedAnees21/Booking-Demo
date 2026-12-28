## About 

This project is a small demonstration of a web application written entirely in rust targeting the comman security patterns to prevent from most AI automated cyber attacks. 

We need to demonstrate a gym class booking system and timetable management web app. The application gives gym owners a straightforward way to manage classes, recurring schedules, individual sessions, trainers, members, bookings, and attendance. Members can browse the timetable and manage their own bookings. Trainers can view their assigned sessions and record attendance.

## Rust 

Rust is chosen since this project is expected to be monolithic binary with SSR to avoid any front-end related insecurities. We have to aim for the best practices of rust at all cost:

- Memory safety
- Shared concurrency per session
- Avoid recurring codes through dynamic trait behaviors and strict generics wherever possible
- Avoid dynamic dispatches as much as you can unless trivial
- proper life times
- Avoid monolithic code, and destructure code sensibly among relevant modules

