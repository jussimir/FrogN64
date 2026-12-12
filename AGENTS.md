# FrogN64

- Compile diretamente neste Mac. Não use Docker nem serviços de compilação remotos.
- O projeto todo, incluindo histórico, SDKs, caches e artefatos, deve ficar abaixo de 10 GB. Confira com `du -sk .` antes de operações grandes e ao terminar.
- Todo download precisa ficar dentro desta pasta. Prefira as ferramentas já instaladas e o Cargo offline. Use `dist/tmp` para temporários e `dist/tools` para ferramentas locais adicionais.
- Para a reescrita, use `./scripts/psp-rust.sh`. O código C++ é referência da versão anterior.
