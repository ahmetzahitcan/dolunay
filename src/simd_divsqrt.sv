`default_nettype none

// Division and square root for all threads of a warp.
//
// FPnew has two divide units to choose from, but neither works for a warp from
// inside of FPnew:
//   * The PULP unit rounds wrongly, and often forgets the inexact flag. FPnew's
//     README warns about it.
//   * The T-Head unit rounds correctly, but is done sooner for some values than
//     for others, for example when the quotient is exact. FPnew takes the results
//     of all lanes when the first lane has one, which can be too early for the
//     others.
//
// So the T-Head units are here, one for each thread, and the operation is done
// when all of them are. It takes one operation at a time.

module simd_divsqrt
    import params_pkg::*;
#(
    parameter type TAG_TYPE = logic
)(
    input wire logic clk,
    input wire logic rst_n,

    input wire logic                  in_valid_i,
    output logic                      in_ready_o,
    input wire fpnew_pkg::operation_e op_i, // DIV or SQRT
    input wire fpnew_pkg::roundmode_e rnd_mode_i,
    input wire simd_data_t            rs1_data_i,
    input wire simd_data_t            rs2_data_i, // SQRT ignores it
    input wire TAG_TYPE               tag_i,

    output logic                               out_valid_o,
    input wire logic                           out_ready_i,
    output simd_data_t                         result_o,
    output fpnew_pkg::status_t [N_THREADS-1:0] status_o,
    output TAG_TYPE                            tag_o
);

    // The operation stays here until it is done, because a unit may look at its
    // operands in more than one cycle.
    logic                  busy_r;
    fpnew_pkg::operation_e op_r;
    fpnew_pkg::roundmode_e rnd_mode_r;
    simd_data_t            rs1_data_r;
    simd_data_t            rs2_data_r;
    TAG_TYPE               tag_r;

    simd_mask_t started_r; // the units that took the operation
    simd_mask_t start_w;   // the units that still have to take it
    simd_mask_t unit_ready_w;
    simd_mask_t unit_done_w;

    // A unit that is done holds its result until it is taken, so all of them are
    // done at the same time in the end.
    assign in_ready_o  = !busy_r;
    assign out_valid_o = &unit_done_w;
    assign tag_o       = tag_r;

    assign start_w = busy_r ? ~started_r : '0;

    always_ff @(posedge clk) begin
        if (!rst_n) begin
            busy_r    <= 1'b0;
            started_r <= '0;
        end else if (!busy_r) begin
            busy_r     <= in_valid_i;
            op_r       <= op_i;
            rnd_mode_r <= rnd_mode_i;
            rs1_data_r <= rs1_data_i;
            rs2_data_r <= rs2_data_i;
            tag_r      <= tag_i;
        end else if (out_valid_o && out_ready_i) begin
            busy_r    <= 1'b0;
            started_r <= '0;
        end else begin
            started_r <= started_r | (start_w & unit_ready_w);
        end
    end

    for (genvar i = 0; i < N_THREADS; i++) begin : gen_units
        fpnew_divsqrt_th_32 #(
            .NumPipeRegs(0)
        ) u_divsqrt (
            .clk_i          (clk),
            .rst_ni         (rst_n),
            .operands_i     ({rs2_data_r[i], rs1_data_r[i]}),
            .is_boxed_i     ('1),
            .rnd_mode_i     (rnd_mode_r),
            .op_i           (op_r),
            .tag_i          (1'b0),
            .mask_i         (1'b1),
            .aux_i          (1'b0),
            .in_valid_i     (start_w[i]),
            .in_ready_o     (unit_ready_w[i]),
            .flush_i        (1'b0),
            .result_o       (result_o[i]),
            .status_o       (status_o[i]),
            .out_valid_o    (unit_done_w[i]),
            .out_ready_i    (out_valid_o && out_ready_i),
            .reg_ena_i      ('0),

            // slang lint_off empty-output-connection
            .extension_bit_o(),
            .tag_o          (),
            .mask_o         (),
            .aux_o          (),
            .busy_o         ()
            // slang lint_on empty-output-connection
        );
    end

endmodule

`default_nettype wire
