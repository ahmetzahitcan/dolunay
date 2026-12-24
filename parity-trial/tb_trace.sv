`default_nettype none

// Runs one image on core_top and writes a line for each instruction that a
// warp commits, in the format of random_kernel.rs, with the cycle at the end:
//
//   sim +image=FILE +trace=FILE
//
// A warp is over when it commits `j .`, which stands in for wdone until the
// core has it. A run that hangs or never ends is stopped, and its trace is short.

module tb_trace;
    import params_pkg::*;
    import control_unit_pkg::*;
    import core_pkg::*;

    localparam int ROM_BYTES = 4096;
    localparam int WRAM_BYTES = 4096;
    localparam int MAX_CYCLES = 60000;
    localparam int MAX_QUIET_CYCLES = 2000; // without a commit by a warp that is not over
    localparam logic [31:0] J_SELF = 32'h0000006F;

    logic clk = 0;
    logic rst_n = 0;
    always #5 clk = ~clk;

    logic [31:0] rom_r [0:ROM_BYTES/4-1];
    logic [$clog2(ROM_BYTES)-1:Z_PC] irom_addr_w;
    logic [31:0] irom_data_r;
    always_ff @(posedge clk) irom_data_r <= rom_r[irom_addr_w];

    core_top #(
        .WRAM_SIZE(WRAM_BYTES),
        .IROM_SIZE(ROM_BYTES)
    ) dut (
        .clk(clk),
        .rst_n(rst_n),
        .start_i(1'b0),
        .ready_o(),
        .wram_addr_o(),
        .wram_wdata_o(),
        .wram_wen_o(),
        .wram_rdata_i('0),
        .irom_addr_a_o(irom_addr_w),
        .irom_data_a_i(irom_data_r),
        .irom_addr_b_o(),
        .irom_data_b_i('0)
    );

    string image, trace;
    int file;
    int cycle_r = 0;
    int last_commit_r = 0;
    logic [N_WARPS-1:0] over_r = '0;

    task automatic write_line(fu_result_s r);
        $fwrite(file, "%0d %h %h ", r.warp_id, {r.pc, 2'b00}, r.mask);
        if (r.instr.rd_used && !(r.instr.rd_idx == 0 && r.instr.rd_regfile == REGFILE_SEL_I)) begin
            $fwrite(file, "%s%0d", r.instr.rd_regfile == REGFILE_SEL_I ? "x" : "f", r.instr.rd_idx);
            for (int t = 0; t < N_THREADS; t++)
                if (r.mask[t]) $fwrite(file, " %h", r.use_uwb ? r.uwb_result : r.wb_result[t]);
        end else begin
            $fwrite(file, "-");
        end
        if (r.instr.fflags_update == FFLAGS_UPDATE_ACC_FPU_STATUS) begin
            $fwrite(file, " |");
            for (int t = 0; t < N_THREADS; t++) if (r.mask[t]) $fwrite(file, " %h", r.fpu_status[t]);
        end else if (r.instr.fflags_update == FFLAGS_UPDATE_CSRW) begin
            $fwrite(file, " =");
            for (int t = 0; t < N_THREADS; t++) if (r.mask[t]) $fwrite(file, " %h", r.csrw_result[t][4:0]);
        end
        $fwrite(file, " @%0d\n", cycle_r);
    endtask

    // The backend commits at most one instruction in a cycle, each warp's in
    // program order.
    always @(posedge clk) begin
        if (rst_n) begin
            cycle_r <= cycle_r + 1;
            if (dut.u_core_backend.cm_stage_valid_r) begin
                automatic fu_result_s r = dut.u_core_backend.cm_fu_result_r;
                if (!over_r[r.warp_id]) begin
                    last_commit_r <= cycle_r;
                    if (rom_r[r.pc[$clog2(ROM_BYTES)-1:Z_PC]] == J_SELF) over_r[r.warp_id] <= 1;
                    else write_line(r);
                end
            end
        end
    end

    initial begin
        if (!$value$plusargs("image=%s", image) || !$value$plusargs("trace=%s", trace))
            $fatal(1, "usage: sim +image=FILE +trace=FILE");
        for (int i = 0; i < ROM_BYTES/4; i++) rom_r[i] = J_SELF;
        $readmemh(image, rom_r);
        file = $fopen(trace, "w");
        repeat (5) @(posedge clk);
        rst_n = 1;
        while (over_r != '1 && cycle_r < MAX_CYCLES && cycle_r - last_commit_r < MAX_QUIET_CYCLES)
            @(posedge clk);
        $fclose(file);
        $display("warps over: %b, cycles: %0d", over_r, cycle_r);
        $finish;
    end
endmodule

`default_nettype wire
