# Code of Conduct

## Our Commitment
We are committed to a respectful, professional, and welcoming environment for everyone participating in EspressoOS. The project covers `no_std` Rust systems programming, Xtensa LX7 / ESP32-S3 hardware bring-up, NOMMU process and memory management, filesystems, embedded networking, SSH-2.0 cryptography, and POSIX / Linux From Scratch compatibility. Technical disagreement is welcome when expressed constructively.

## Expected Behavior
- Be respectful, professional, and considerate.
- Critique technical decisions and evidence, never individuals.
- Welcome contributors with different backgrounds and experience.
- Explain disagreements clearly and remain open to review.
- Respect project processes and maintainer decisions.
- Protect Wi-Fi credentials, SSH private keys, NVS dumps, password hashes, and non-public vulnerability details.
- Use reproducible evidence when discussing kernel behavior, hardware constraints, POSIX semantics, or cryptography.

## Unacceptable Behavior
Harassment, discrimination, threats, intimidation, personal attacks, doxxing, publishing confidential information, deliberately misrepresenting build, test, or hardware verification evidence, and repeatedly disrupting technical discussions are not acceptable.

## Technical Discussions
Disagreements about ESP32-S3 hardware limits (NOMMU flat addressing, 16 KB PSRAM-Exec slots, SRAM/PSRAM budgets), Xtensa ABI semantics, syscall contracts, filesystem persistence, cryptographic primitives, or POSIX / Linux From Scratch adaptations must remain evidence-based. Report suspected specification or hardware discrepancies with the applicable reference, a minimal reproducible command sequence or test case, and exact build or serial output. Never publish real network credentials or private keys.

A technical disagreement alone is not a Code of Conduct violation. Contributors may request clarification or propose alternatives through normal review channels.

## Maintainer Responsibilities
Maintainers may edit or remove contributions and restrict participation when necessary to protect the community. Reports should be handled as confidentially as reasonably possible. Retaliation against good-faith reporters is prohibited.

## Reporting
Report unacceptable behavior privately to the project maintainers using a private contact or reporting mechanism listed by the repository. Do not publish sensitive details in an issue. For vulnerabilities, follow [SECURITY.md](SECURITY.md).

Include a description, relevant project space and approximate date, links or context, and any immediate confidentiality concern.

## Enforcement
Maintainers will review reports and determine a proportionate response. Actions may include a warning, content removal, temporary restriction, or permanent exclusion.

## Scope
This policy applies to repository issues, pull requests, code reviews, project communication channels, and public spaces when someone is representing the project.

## Attribution
This policy is informed by the principles and structure of Contributor Covenant 2.1 and adapted for this project's technical and security-sensitive context.
